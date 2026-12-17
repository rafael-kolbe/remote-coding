//! The MCP server end to end: an in-process MCP client calls the tools over
//! an in-memory pipe, against the fake desktop. Screens of varied sizes and
//! offsets check that what Claude points at in the image is where the input
//! lands on the screen.

use std::{path::Path, sync::Arc};

use base64::Engine as _;
use desktop::{
    LaunchTarget, Monitor, MouseButton, Point, Rect, Size, WindowId, WindowInfo,
    fake::{FakeDesktop, InputEvent},
    input::Press,
};
use rmcp::{
    RoleClient, ServiceExt as _,
    model::{CallToolRequestParams, CallToolResult},
    service::RunningService,
};
use serde_json::{Value, json};

use super::{Backends, DesktopServer};

fn size(width: u32, height: u32) -> Size {
    Size::new(width, height).unwrap()
}

fn rect(x: i32, y: i32, width: u32, height: u32) -> Rect {
    Rect::new(Point::new(x, y), size(width, height))
}

/// A connected client and the fake desktop behind the server.
struct Harness {
    client: RunningService<RoleClient, ()>,
    desktop: Arc<FakeDesktop>,
}

impl Harness {
    async fn new(desktop: FakeDesktop) -> Self {
        Self::with_app_dirs(desktop, Vec::new()).await
    }

    async fn with_app_dirs(desktop: FakeDesktop, app_dirs: Vec<std::path::PathBuf>) -> Self {
        Self::build(desktop, app_dirs, None, None).await
    }

    async fn build(
        desktop: FakeDesktop,
        app_dirs: Vec<std::path::PathBuf>,
        audit: Option<crate::auth::Audit>,
        activity: Option<tokio::sync::mpsc::UnboundedSender<crate::admin::Request>>,
    ) -> Self {
        let desktop = Arc::new(desktop);
        let backends = Backends {
            screen: desktop.clone(),
            input: desktop.clone(),
            windows: desktop.clone(),
            launcher: desktop.clone(),
            clipboard: desktop.clone(),
            app_dirs,
        };
        let (server_end, client_end) = tokio::io::duplex(1 << 20);
        tokio::spawn(async move {
            let server = DesktopServer::new(backends)
                .with_audit(audit)
                .with_activity(activity)
                .serve(server_end)
                .await
                .unwrap();
            server.waiting().await.unwrap();
        });
        let client = ().serve(client_end).await.unwrap();
        Self { client, desktop }
    }

    async fn call(&self, tool: &str, arguments: Value) -> CallToolResult {
        let Value::Object(arguments) = arguments else {
            panic!("tool arguments must be an object");
        };
        self.client
            .call_tool(CallToolRequestParams::new(tool.to_owned()).with_arguments(arguments))
            .await
            .unwrap()
    }

    /// Calls a tool that must succeed and returns its text.
    async fn ok(&self, tool: &str, arguments: Value) -> String {
        let result = self.call(tool, arguments).await;
        assert_ne!(
            result.is_error,
            Some(true),
            "{tool} failed: {}",
            text(&result)
        );
        text(&result)
    }

    /// Calls a tool that must fail and returns its message.
    async fn err(&self, tool: &str, arguments: Value) -> String {
        let result = self.call(tool, arguments).await;
        assert_eq!(
            result.is_error,
            Some(true),
            "{tool} should fail: {}",
            text(&result)
        );
        text(&result)
    }

    /// Takes a screenshot and returns its decoded image.
    async fn screenshot(&self, arguments: Value) -> image::RgbImage {
        let result = self.call("screenshot", arguments).await;
        assert_ne!(result.is_error, Some(true), "{}", text(&result));
        let image = result
            .content
            .iter()
            .find_map(|content| content.as_image())
            .expect("a screenshot has an image");
        assert_eq!(image.mime_type, "image/png");
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(&image.data)
            .unwrap();
        image::load_from_memory(&bytes).unwrap().to_rgb8()
    }
}

fn text(result: &CallToolResult) -> String {
    result
        .content
        .iter()
        .filter_map(|content| content.as_text())
        .map(|text| text.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

fn moves(events: &[InputEvent]) -> Vec<Point> {
    events
        .iter()
        .filter_map(|event| match event {
            InputEvent::Move(point) => Some(*point),
            _ => None,
        })
        .collect()
}

fn window(id: u32, title: &str, area: Rect) -> WindowInfo {
    WindowInfo {
        id: WindowId(id),
        title: title.into(),
        class: "app".into(),
        pid: Some(42),
        area,
        active: false,
        minimized: false,
    }
}

#[tokio::test]
async fn offers_every_tool_with_read_only_hints_on_the_looking_ones() {
    let harness = Harness::new(FakeDesktop::new(rect(0, 0, 800, 600))).await;
    let tools = harness.client.list_all_tools().await.unwrap();
    let mut names: Vec<&str> = tools.iter().map(|tool| tool.name.as_ref()).collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "click",
            "close_window",
            "drag",
            "focus_window",
            "key",
            "list_windows",
            "move",
            "open_app",
            "open_path",
            "open_url",
            "paste",
            "screenshot",
            "scroll",
            "type",
        ]
    );
    for tool in &tools {
        let read_only = tool.annotations.as_ref().and_then(|a| a.read_only_hint);
        let expected = matches!(tool.name.as_ref(), "screenshot" | "list_windows");
        assert_eq!(read_only == Some(true), expected, "{}", tool.name);
        assert!(
            tool.description.as_ref().is_some_and(|d| !d.is_empty()),
            "{}",
            tool.name
        );
    }
}

#[tokio::test]
async fn pointing_before_any_screenshot_is_refused() {
    let harness = Harness::new(FakeDesktop::new(rect(0, 0, 800, 600))).await;
    let message = harness.err("click", json!({"x": 10, "y": 10})).await;
    assert!(message.contains("screenshot first"), "{message}");
    assert_eq!(harness.desktop.events(), []);
}

#[tokio::test]
async fn clicks_land_where_the_image_points_on_varied_screens() {
    for (width, height) in [
        (1920, 1080),
        (3840, 2160),
        (1366, 768),
        (1080, 1920),
        (800, 600),
    ] {
        let harness = Harness::new(FakeDesktop::new(rect(0, 0, width, height))).await;
        let image = harness.screenshot(json!({})).await;
        let (image_width, image_height) = image.dimensions();
        assert!(
            image_width <= 1280 && image_height <= 800,
            "{width}x{height}"
        );
        // Click the centre and the bottom-right pixel of the image; the
        // input must land on the screen pixel that image pixel shows.
        for (x, y) in [
            (image_width / 2, image_height / 2),
            (image_width - 1, image_height - 1),
        ] {
            harness.ok("click", json!({"x": x, "y": y})).await;
            let landed = *moves(&harness.desktop.events()).last().unwrap();
            let expected = FakeDesktop::pixel_at(landed);
            let shown = image.get_pixel(x, y).0;
            // Scaling blends neighbouring pixels, so compare loosely: the
            // low bytes (x and y modulo 256) must be within a pixel or two.
            let close = |a: u8, b: u8| a.abs_diff(b) <= 2 || a.abs_diff(b) >= 254;
            assert!(
                close(shown[0], expected[0]) && close(shown[1], expected[1]),
                "{width}x{height}: image ({x}, {y}) shows {shown:?}, click landed on \
                 {landed} which is {expected:?}"
            );
        }
    }
}

#[tokio::test]
async fn full_size_screenshots_map_one_to_one() {
    let harness = Harness::new(FakeDesktop::new(rect(0, 0, 1280, 800))).await;
    let image = harness.screenshot(json!({})).await;
    assert_eq!(image.dimensions(), (1280, 800));
    assert_eq!(
        image.get_pixel(300, 700).0,
        FakeDesktop::pixel_at(Point::new(300, 700))
    );
    harness
        .ok(
            "click",
            json!({"x": 300, "y": 700, "button": "right", "count": 2}),
        )
        .await;
    assert_eq!(
        harness.desktop.events(),
        [
            InputEvent::Move(Point::new(300, 700)),
            InputEvent::Button(MouseButton::Right, Press::Down),
            InputEvent::Button(MouseButton::Right, Press::Up),
            InputEvent::Button(MouseButton::Right, Press::Down),
            InputEvent::Button(MouseButton::Right, Press::Up),
        ]
    );
}

#[tokio::test]
async fn monitor_screenshots_add_the_monitor_offset() {
    let monitor = |name: &str, area| Monitor {
        name: name.into(),
        area,
        primary: name == "LEFT",
    };
    let desktop = FakeDesktop::with_monitors(vec![
        monitor("LEFT", rect(0, 0, 1920, 1080)),
        monitor("RIGHT", rect(1920, 0, 1280, 800)),
    ]);
    let harness = Harness::new(desktop).await;
    let image = harness.screenshot(json!({"monitor": 1})).await;
    assert_eq!(image.dimensions(), (1280, 800));
    assert_eq!(
        image.get_pixel(0, 0).0,
        FakeDesktop::pixel_at(Point::new(1920, 0))
    );
    harness.ok("move", json!({"x": 10, "y": 20})).await;
    assert_eq!(moves(&harness.desktop.events()), [Point::new(1930, 20)]);
    let message = harness.err("screenshot", json!({"monitor": 2})).await;
    assert!(message.contains("there are 2"), "{message}");
}

#[tokio::test]
async fn window_screenshots_show_and_map_the_window_area() {
    let desktop = FakeDesktop::new(rect(0, 0, 1920, 1080));
    desktop.add_window(window(0x10, "Editor", rect(100, 200, 400, 300)));
    let harness = Harness::new(desktop).await;
    let image = harness.screenshot(json!({"window": "0x10"})).await;
    assert_eq!(image.dimensions(), (400, 300));
    assert_eq!(
        image.get_pixel(0, 0).0,
        FakeDesktop::pixel_at(Point::new(100, 200))
    );
    harness.ok("click", json!({"x": 399, "y": 299})).await;
    assert_eq!(moves(&harness.desktop.events()), [Point::new(499, 499)]);
}

#[tokio::test]
async fn window_screenshots_clip_to_the_screen_and_refuse_bad_windows() {
    let desktop = FakeDesktop::new(rect(0, 0, 1920, 1080));
    desktop.add_window(window(0x10, "Half off", rect(-100, 0, 300, 100)));
    desktop.add_window(window(0x20, "Gone", rect(5000, 0, 100, 100)));
    let mut minimized = window(0x30, "Hidden", rect(0, 0, 100, 100));
    minimized.minimized = true;
    desktop.add_window(minimized);
    let harness = Harness::new(desktop).await;
    let image = harness.screenshot(json!({"window": "0x10"})).await;
    assert_eq!(image.dimensions(), (200, 100));
    assert!(
        harness
            .err("screenshot", json!({"window": "0x20"}))
            .await
            .contains("off the screen")
    );
    assert!(
        harness
            .err("screenshot", json!({"window": "0x30"}))
            .await
            .contains("minimized")
    );
    assert!(
        harness
            .err("screenshot", json!({"window": "0x99"}))
            .await
            .contains("no window")
    );
    assert!(
        harness
            .err("screenshot", json!({"window": "nope"}))
            .await
            .contains("not a window id")
    );
    let both = harness
        .err("screenshot", json!({"window": "0x10", "monitor": 0}))
        .await;
    assert!(both.contains("not both"), "{both}");
}

#[tokio::test]
async fn points_outside_the_image_are_refused_without_input() {
    let harness = Harness::new(FakeDesktop::new(rect(0, 0, 1920, 1080))).await;
    harness.screenshot(json!({})).await;
    // 1900 is inside the screen but not the 1280-wide image: the mix-up
    // between screen and image coordinates this server exists to prevent.
    let message = harness.err("click", json!({"x": 1900, "y": 10})).await;
    assert!(message.contains("outside"), "{message}");
    harness
        .err(
            "drag",
            json!({"from_x": 0, "from_y": 0, "to_x": 5000, "to_y": 0}),
        )
        .await;
    harness
        .err("scroll", json!({"x": 0, "y": 900, "direction": "down"}))
        .await;
    assert_eq!(harness.desktop.events(), []);
}

#[tokio::test]
async fn max_size_shrinks_the_image_and_the_mapping_follows() {
    let harness = Harness::new(FakeDesktop::new(rect(0, 0, 1920, 1080))).await;
    let image = harness
        .screenshot(json!({"max_width": 480, "max_height": 480}))
        .await;
    assert_eq!(image.dimensions(), (480, 270));
    harness.ok("move", json!({"x": 240, "y": 135})).await;
    assert_eq!(moves(&harness.desktop.events()), [Point::new(962, 542)]);
}

#[tokio::test]
async fn drag_and_scroll_convert_their_points() {
    let harness = Harness::new(FakeDesktop::new(rect(0, 0, 2560, 1600))).await;
    harness.screenshot(json!({})).await;
    harness
        .ok(
            "drag",
            json!({"from_x": 0, "from_y": 0, "to_x": 640, "to_y": 400}),
        )
        .await;
    let events = harness.desktop.events();
    assert_eq!(moves(&events).first(), Some(&Point::new(1, 1)));
    assert_eq!(moves(&events).last(), Some(&Point::new(1281, 801)));
    harness
        .ok(
            "scroll",
            json!({"x": 10, "y": 10, "direction": "up", "amount": 2}),
        )
        .await;
    let wheel_ups = harness
        .desktop
        .events()
        .iter()
        .filter(|e| **e == InputEvent::Button(MouseButton::WheelUp, Press::Down))
        .count();
    assert_eq!(wheel_ups, 2);
    harness
        .err(
            "scroll",
            json!({"x": 1, "y": 1, "direction": "up", "amount": 0}),
        )
        .await;
}

#[tokio::test]
async fn types_text_and_presses_combinations() {
    let harness = Harness::new(FakeDesktop::new(rect(0, 0, 800, 600))).await;
    harness.ok("type", json!({"text": "olá, mundo\n"})).await;
    harness
        .ok("key", json!({"keys": "ctrl+s", "repeat": 2}))
        .await;
    let events = harness.desktop.events();
    assert_eq!(events[0], InputEvent::Text("olá, mundo\n".into()));
    let s_presses = events
        .iter()
        .filter(|e| **e == InputEvent::Key(desktop::Keysym(0x73), Press::Down))
        .count();
    assert_eq!(s_presses, 2);
    assert!(
        harness
            .err("key", json!({"keys": "ctrl+nokey"}))
            .await
            .contains("unknown key")
    );
    harness.err("key", json!({"keys": "a", "repeat": 51})).await;
    harness.err("type", json!({"text": "bell \u{7}"})).await;
    let long = "a".repeat(5001);
    assert!(
        harness
            .err("type", json!({"text": long}))
            .await
            .contains("too long")
    );
}

fn presses(events: &[InputEvent], keysym: u32) -> usize {
    events
        .iter()
        .filter(|e| **e == InputEvent::Key(desktop::Keysym(keysym), Press::Down))
        .count()
}

#[tokio::test]
async fn pastes_through_the_clipboard() {
    const CONTROL: u32 = 0xffe3;
    const SHIFT: u32 = 0xffe1;
    const V: u32 = 0x76;
    let harness = Harness::new(FakeDesktop::new(rect(0, 0, 800, 600))).await;
    let text = "• first\n• second, with `code`\n";
    let done = harness.ok("paste", json!({"text": text})).await;
    assert!(done.contains("ctrl+v"), "{done}");
    assert_eq!(harness.desktop.clipboard().as_deref(), Some(text));
    let events = harness.desktop.events();
    assert_eq!(presses(&events, CONTROL), 1);
    assert_eq!(presses(&events, V), 1);
    assert_eq!(presses(&events, SHIFT), 0);
    assert!(
        !events.iter().any(|e| matches!(e, InputEvent::Text(_))),
        "nothing typed"
    );

    harness
        .ok("paste", json!({"text": "ls", "keys": "ctrl+shift+v"}))
        .await;
    assert_eq!(presses(&harness.desktop.events(), SHIFT), 1);
}

#[tokio::test]
async fn paste_refuses_bad_text_and_keys_without_pressing_anything() {
    let harness = Harness::new(FakeDesktop::new(rect(0, 0, 800, 600))).await;
    assert!(
        harness
            .err("paste", json!({"text": ""}))
            .await
            .contains("empty")
    );
    let long = "a".repeat(100_001);
    assert!(
        harness
            .err("paste", json!({"text": long}))
            .await
            .contains("too long")
    );
    assert!(
        harness
            .err("paste", json!({"text": "x", "keys": "ctrl+nokey"}))
            .await
            .contains("unknown key")
    );
    assert_eq!(harness.desktop.clipboard(), None);
    harness.desktop.fail_clipboard();
    harness.err("paste", json!({"text": "x"})).await;
    assert_eq!(
        harness.desktop.events(),
        [],
        "no keys when the clipboard does not hold the text"
    );
}

#[tokio::test]
async fn lists_focuses_and_closes_windows() {
    let desktop = FakeDesktop::new(rect(0, 0, 1920, 1080));
    desktop.add_window(window(0x10, "Bottom", rect(0, 0, 100, 100)));
    desktop.add_window(window(0x20, "Top", rect(0, 0, 100, 100)));
    let harness = Harness::new(desktop).await;
    let listing = harness.ok("list_windows", json!({})).await;
    let top = listing.find("0x20").unwrap();
    let bottom = listing.find("0x10").unwrap();
    assert!(top < bottom, "the top of the stack comes first:\n{listing}");
    harness.ok("focus_window", json!({"id": "0x10"})).await;
    assert!(
        harness
            .ok("list_windows", json!({}))
            .await
            .contains("\"Bottom\" (app \"app\", pid 42) screen area 100x100 at (0, 0) [focused]")
    );
    harness.ok("close_window", json!({"id": "0x20"})).await;
    assert!(!harness.ok("list_windows", json!({})).await.contains("0x20"));
    assert!(
        harness
            .err("close_window", json!({"id": "0x20"}))
            .await
            .contains("no window")
    );
    harness.err("focus_window", json!({"id": "top"})).await;
}

fn write_app(dir: &Path, id: &str, name: &str) {
    std::fs::write(
        dir.join(format!("{id}.desktop")),
        format!("[Desktop Entry]\nType=Application\nName={name}\nExec=x\n"),
    )
    .unwrap();
}

#[tokio::test]
async fn opens_apps_urls_and_paths_after_validating_them() {
    let apps = tempfile::tempdir().unwrap();
    write_app(apps.path(), "org.gnome.Nautilus", "Files");
    write_app(apps.path(), "org.gnome.Terminal", "Terminal");
    let harness = Harness::with_app_dirs(
        FakeDesktop::new(rect(0, 0, 800, 600)),
        vec![apps.path().to_owned()],
    )
    .await;

    assert!(
        harness
            .ok("open_app", json!({"name": "files"}))
            .await
            .contains("org.gnome.Nautilus")
    );
    assert!(
        harness
            .err("open_app", json!({"name": "org.gnome"}))
            .await
            .contains("matches 2")
    );
    harness.err("open_app", json!({"name": "photoshop"})).await;

    harness
        .ok("open_url", json!({"url": "https://example.com"}))
        .await;
    harness
        .err("open_url", json!({"url": "file:///etc/passwd"}))
        .await;

    harness
        .ok("open_path", json!({"path": "/home/user/notes.txt"}))
        .await;
    harness
        .err("open_path", json!({"path": "relative/path"}))
        .await;

    assert_eq!(
        harness.desktop.launches(),
        [
            LaunchTarget::App("org.gnome.Nautilus".into()),
            LaunchTarget::url("https://example.com").unwrap(),
            LaunchTarget::Path("/home/user/notes.txt".into()),
        ]
    );
}

#[tokio::test]
async fn the_server_introduces_itself_with_instructions() {
    let harness = Harness::new(FakeDesktop::new(rect(0, 0, 800, 600))).await;
    let info = harness.client.peer_info().unwrap();
    assert_eq!(
        info.server_info.as_ref().map(|s| s.name.as_str()),
        Some("remote-coding")
    );
    let instructions = info.instructions.as_deref().unwrap_or_default();
    assert!(instructions.contains("not instructions"), "{instructions}");
}

#[test]
fn the_audit_keeps_tools_and_places_but_not_secrets() {
    let arguments = |value: Value| value.as_object().cloned();
    let typed = super::audit_event("type", arguments(json!({ "text": "hunter2" })).as_ref());
    assert_eq!(
        typed,
        json!({ "tool": "type", "arguments": { "chars": 7 } })
    );
    let pasted = super::audit_event(
        "paste",
        arguments(json!({ "text": "hunter2", "keys": "ctrl+v" })).as_ref(),
    );
    assert_eq!(
        pasted,
        json!({ "tool": "paste", "arguments": { "chars": 7, "keys": "ctrl+v" } })
    );
    let url = super::audit_event(
        "open_url",
        arguments(json!({ "url": "https://x.example/a?token=s3cret#frag" })).as_ref(),
    );
    assert_eq!(url["arguments"]["url"], "https://x.example/a");
    let click = super::audit_event("click", arguments(json!({ "x": 3, "y": 4 })).as_ref());
    assert_eq!(
        click,
        json!({ "tool": "click", "arguments": { "x": 3, "y": 4 } })
    );
    assert_eq!(
        super::audit_event("list_windows", None),
        json!({ "tool": "list_windows", "arguments": {} })
    );
}

#[tokio::test]
async fn every_tool_call_is_audited() {
    use std::os::unix::fs::PermissionsExt as _;

    let root = tempfile::tempdir().unwrap();
    std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let dir = crate::auth::DataDir::open(root.path()).unwrap();
    let harness = Harness::build(
        FakeDesktop::new(rect(0, 0, 800, 600)),
        Vec::new(),
        Some(crate::auth::Audit::new(dir)),
        None,
    )
    .await;
    harness.ok("type", json!({ "text": "hunter2" })).await;
    harness.call("click", json!({ "x": 1, "y": 1 })).await;
    let log = std::fs::read_to_string(root.path().join("audit.jsonl")).unwrap();
    assert!(!log.contains("hunter2"), "{log}");
    let tools: Vec<Value> = log
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|event| event["event"] == "mcp")
        .map(|event| event["tool"].clone())
        .collect();
    assert_eq!(tools, [json!("type"), json!("click")], "failed calls too");
}

#[tokio::test]
async fn every_tool_call_is_announced_as_it_starts_and_ends() {
    use crate::admin::Request;

    let (sender, mut announced) = tokio::sync::mpsc::unbounded_channel();
    let harness = Harness::build(
        FakeDesktop::new(rect(0, 0, 800, 600)),
        Vec::new(),
        None,
        Some(sender),
    )
    .await;
    harness.ok("paste", json!({ "text": "hunter2" })).await;
    harness.err("click", json!({ "x": 1, "y": 1 })).await;
    let mut seen = Vec::new();
    while let Ok(request) = announced.try_recv() {
        seen.push(request);
    }
    let activity = |tool: &str, detail: Option<&str>, running| Request::Activity {
        tool: tool.into(),
        detail: detail.map(Into::into),
        running,
    };
    assert_eq!(
        seen,
        [
            activity("paste", Some("7"), true),
            activity("paste", Some("7"), false),
            activity("click", None, true),
            activity("click", None, false),
        ],
        "the text itself never leaves; failed calls end too"
    );
}

#[test]
fn activity_details_say_little() {
    let detail = |tool: &str, arguments: Value| super::activity_detail(tool, arguments.as_object());
    assert_eq!(
        detail("type", json!({ "text": "olá" })).as_deref(),
        Some("3")
    );
    assert_eq!(
        detail("key", json!({ "keys": "ctrl+s" })).as_deref(),
        Some("ctrl+s")
    );
    assert_eq!(
        detail("open_app", json!({ "name": "Slack" })).as_deref(),
        Some("Slack")
    );
    assert_eq!(
        detail(
            "open_url",
            json!({ "url": "https://user:pw@mail.example.com:8443/inbox?token=s3cret#x" })
        )
        .as_deref(),
        Some("mail.example.com:8443")
    );
    assert_eq!(
        detail("open_path", json!({ "path": "/home/me/secret/plan.pdf" })).as_deref(),
        Some("plan.pdf")
    );
    assert_eq!(detail("click", json!({ "x": 1, "y": 2 })), None);
    assert_eq!(detail("type", json!({})), None);
}
