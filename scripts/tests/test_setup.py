"""Tests for scripts/setup.py, the guided install. A fake system stands in
for the machine and the person: nothing is installed, run or asked for real."""

import importlib.util
import sys
import unittest
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parent.parent

spec = importlib.util.spec_from_file_location("setup_wizard", SCRIPTS / "setup.py")
setup = importlib.util.module_from_spec(spec)
# Registered first: dataclasses look their module up while the class is made.
sys.modules["setup_wizard"] = setup
spec.loader.exec_module(setup)


class FakeSystem(setup.System):
    """A machine where everything is in place, changed per test; the person's
    answers come from queues, and every command is recorded."""

    def __init__(self) -> None:
        self.environ = {"XDG_SESSION_TYPE": "x11", "DISPLAY": ":0", "XAUTHORITY": "/run/xauth"}
        self.programs = {"docker", "make", "claude", "adb", "apt-get", "systemctl"}
        self.files: dict[Path, str] = {Path("/run/xauth"): ""}
        self.responses: dict[tuple[str, ...], tuple[int, str]] = {
            ("docker", "info"): (0, "29.0.0\n"),
            ("docker", "compose"): (0, "2.29.1\n"),
            ("systemctl", "--user"): (0, "running\n"),
            ("systemctl", "--user", "is-enabled"): (1, "disabled\n"),
            ("claude", "--version"): (0, "2.1.0 (Claude Code)\n"),
            (str(setup.WHISPER_PYTHON), "-c"): (0, ""),
        }
        self.files[setup.WHISPER_PYTHON] = ""
        self.kernel_name = "Linux"
        self.free = 100.0
        self.answers: list[bool] = []
        self.choices: list[int] = []
        self.texts: list[str] = []
        self.ran: list[tuple[str, ...]] = []
        self.interactive_codes: dict[tuple[str, ...], int] = {}
        self.said: list[str] = []

    def env(self, name):
        return self.environ.get(name)

    def which(self, program):
        return f"/usr/bin/{program}" if program in self.programs else None

    def kernel(self):
        return self.kernel_name

    def exists(self, path):
        return Path(path) in self.files

    def read(self, path):
        return self.files[Path(path)]

    def free_gb(self, path):
        return self.free

    def run(self, *command):
        self.ran.append(command)
        # The most specific response wins: `systemctl --user is-enabled …`
        # over `systemctl --user …`.
        for prefix in sorted(self.responses, key=len, reverse=True):
            if command[: len(prefix)] == prefix:
                return self.responses[prefix]
        return 1, ""

    def interactive(self, *command):
        self.ran.append(command)
        return self.interactive_codes.get(command, 0)

    def say(self, text=""):
        self.said.append(text)

    def ask(self, question, default=True):
        return self.answers.pop(0)

    def choose(self, question, options):
        return self.choices.pop(0)

    def text(self, question, default=""):
        return self.texts.pop(0)

    def sleep(self, seconds):
        pass

    def output(self) -> str:
        return "\n".join(self.said)


def by_name(found, name):
    return next(check for check in found if check.name == name)


class ChecksTest(unittest.TestCase):
    def test_a_ready_machine_passes_everything(self):
        found = setup.checks(FakeSystem())
        self.assertTrue(all(check.ok for check in found), [c for c in found if not c.ok])

    def test_not_linux_stops_at_once(self):
        system = FakeSystem()
        system.kernel_name = "Darwin"
        found = setup.checks(system)
        self.assertEqual([check.name for check in found], ["Linux"])
        self.assertFalse(found[0].ok)

    def test_wayland_is_explained_with_the_way_to_xorg(self):
        system = FakeSystem()
        system.environ["XDG_SESSION_TYPE"] = "wayland"
        check = by_name(setup.checks(system), "Sessão X11")
        self.assertFalse(check.ok)
        self.assertIn("Xorg", check.fix)

    def test_no_display_means_a_terminal_outside_the_desktop(self):
        system = FakeSystem()
        del system.environ["DISPLAY"]
        self.assertFalse(by_name(setup.checks(system), "Sessão X11").ok)

    def test_docker_without_permission_is_only_explained(self):
        system = FakeSystem()
        system.responses[("docker", "info")] = (1, "permission denied while trying to connect")
        check = by_name(setup.checks(system), "Docker")
        self.assertFalse(check.ok)
        self.assertIn("usermod -aG docker", check.fix)
        self.assertIsNone(check.package, "never offered as an automatic change")

    def test_compose_too_old_or_missing(self):
        system = FakeSystem()
        system.responses[("docker", "compose")] = (0, "v2.20.2\n")
        self.assertFalse(by_name(setup.checks(system), "Docker Compose").ok)
        system.responses[("docker", "compose")] = (0, "2.24.0\n")
        self.assertTrue(by_name(setup.checks(system), "Docker Compose").ok)
        system.responses[("docker", "compose")] = (1, "unknown command")
        self.assertFalse(by_name(setup.checks(system), "Docker Compose").ok)

    def test_a_degraded_user_systemd_still_runs_units(self):
        system = FakeSystem()
        system.responses[("systemctl", "--user")] = (1, "degraded\n")
        self.assertTrue(by_name(setup.checks(system), "systemd de usuário").ok)

    def test_adb_is_needed_only_for_android(self):
        system = FakeSystem()
        system.programs.discard("adb")
        self.assertFalse(by_name(setup.checks(system, android=True), "adb").ok)
        names = [check.name for check in setup.checks(system, android=False)]
        self.assertNotIn("adb", names)

    def test_little_disk_warns_without_blocking(self):
        system = FakeSystem()
        system.free = 1.0
        check = by_name(setup.checks(system), "Espaço em disco")
        self.assertFalse(check.ok)
        self.assertFalse(check.blocks)

    def test_version_parsing(self):
        self.assertEqual(setup.version("Docker Compose version v2.29.7"), (2, 29, 7))
        self.assertEqual(setup.version("5.8"), (5, 8))
        self.assertIsNone(setup.version("none"))


class InstallTest(unittest.TestCase):
    def missing_adb(self):
        system = FakeSystem()
        system.programs.discard("adb")
        return system, setup.checks(system)

    def test_nothing_is_installed_without_a_yes(self):
        system, found = self.missing_adb()
        system.answers = [False]
        setup.offer_installs(system, found)
        self.assertFalse(any(command[0] == "sudo" for command in system.ran))
        self.assertFalse(by_name(found, "adb").ok)

    def test_a_yes_installs_with_the_distributions_package(self):
        system, found = self.missing_adb()
        system.answers = [True]
        system.interactive_codes[("sudo", "apt-get", "install", "-y", "adb")] = 0
        original = system.interactive

        def installs(*command):
            system.programs.add("adb")
            return original(*command)

        system.interactive = installs
        setup.offer_installs(system, found)
        self.assertIn(("sudo", "apt-get", "install", "-y", "adb"), system.ran)
        self.assertTrue(by_name(found, "adb").ok)

    def test_fedora_names_it_android_tools(self):
        system, found = self.missing_adb()
        system.programs = (system.programs - {"apt-get"}) | {"dnf"}
        system.answers = [True]
        setup.offer_installs(system, found)
        self.assertIn(("sudo", "dnf", "install", "-y", "android-tools"), system.ran)

    def test_a_failed_install_stays_missing(self):
        system, found = self.missing_adb()
        system.answers = [True]
        system.interactive_codes[("sudo", "apt-get", "install", "-y", "adb")] = 100
        setup.offer_installs(system, found)
        self.assertFalse(by_name(found, "adb").ok)

    def test_no_package_manager_gives_advice_only(self):
        system, found = self.missing_adb()
        system.programs.discard("apt-get")
        setup.offer_installs(system, found)
        self.assertFalse(any(command[0] == "sudo" for command in system.ran))
        self.assertIn("gerenciador de pacotes", system.output())

    def test_blocking_checks_can_be_fixed_by_hand_and_checked_again(self):
        system = FakeSystem()
        system.environ["XDG_SESSION_TYPE"] = "wayland"
        system.choices = [0]
        original = system.choose

        def fixes(question, options):
            system.environ["XDG_SESSION_TYPE"] = "x11"
            return original(question, options)

        system.choose = fixes
        self.assertTrue(setup.system_ready(system, android=True))

    def test_stopping_while_something_blocks(self):
        system = FakeSystem()
        system.programs.discard("docker")
        system.choices = [1]
        self.assertFalse(setup.system_ready(system, android=True))


class StepTest(unittest.TestCase):
    """The pattern every step follows: skip if done, the automatic way, and
    the way by hand when that fails, checked before going on."""

    def step(self, done_after_auto: bool, consent: str | None = "go?"):
        self.state = {"done": False, "autos": 0}

        def auto(system):
            self.state["autos"] += 1
            self.state["done"] = done_after_auto
            return done_after_auto

        return setup.Step(
            "thing",
            done=lambda system: self.state["done"],
            auto=auto,
            manual="do it by hand",
            consent=consent,
        )

    def test_already_done_is_skipped_without_asking(self):
        step = self.step(True)
        self.state["done"] = True
        system = FakeSystem()
        self.assertTrue(setup.run_step(system, step))
        self.assertEqual(self.state["autos"], 0)

    def test_the_automatic_way(self):
        system = FakeSystem()
        system.answers = [True]
        self.assertTrue(setup.run_step(system, self.step(True)))
        self.assertNotIn("do it by hand", system.output())

    def test_a_failure_shows_the_way_by_hand_and_checks_the_result(self):
        step = self.step(False)
        system = FakeSystem()
        system.answers = [True]
        # Says it is done before it is, then really does it.
        system.choices = [0, 0]
        original = system.choose
        calls = []

        def person(question, options):
            calls.append(question)
            if len(calls) == 2:
                self.state["done"] = True
            return original(question, options)

        system.choose = person
        self.assertTrue(setup.run_step(system, step))
        self.assertIn("do it by hand", system.output())
        self.assertIn("Ainda não está pronto", system.output())

    def test_trying_the_automatic_way_again(self):
        step = self.step(False)
        system = FakeSystem()
        system.answers = [True]
        system.choices = [1, 2]
        self.assertFalse(setup.run_step(system, step))
        self.assertEqual(self.state["autos"], 2)

    def test_declining_the_automatic_way_goes_to_the_way_by_hand(self):
        step = self.step(True)
        system = FakeSystem()
        system.answers = [False]
        system.choices = [2]
        self.assertFalse(setup.run_step(system, step))
        self.assertEqual(self.state["autos"], 0)
        self.assertIn("do it by hand", system.output())

    def test_an_automatic_way_that_claims_success_is_still_checked(self):
        state = {"autos": 0}
        step = setup.Step(
            "thing",
            done=lambda system: False,
            auto=lambda system: state.__setitem__("autos", 1) or True,
            manual="do it by hand",
        )
        system = FakeSystem()
        system.choices = [2]
        self.assertFalse(setup.run_step(system, step))


class PrivacyAndCleanupTest(unittest.TestCase):
    def test_the_notice_is_shown_and_accepting_it_turns_the_tools_on(self):
        system = FakeSystem()
        system.answers = [True]
        self.assertEqual(setup.desktop_choice(system), "with")
        self.assertIn("Anthropic", system.output())

    def test_declining_offers_to_go_on_without_the_tools_and_says_what_is_lost(self):
        system = FakeSystem()
        system.answers = [False, True]
        self.assertEqual(setup.desktop_choice(system), "without")
        self.assertIn("não consegue clicar nem digitar", system.output())

    def test_declining_both_stops(self):
        system = FakeSystem()
        system.answers = [False, False]
        self.assertEqual(setup.desktop_choice(system), "stop")

    def test_already_registered_means_accepted_before(self):
        system = FakeSystem()
        system.responses[("claude", "mcp", "get")] = (0, "desktop\n")
        self.assertEqual(setup.desktop_choice(system), "with")
        self.assertNotIn("Anthropic", system.output(), "not asked again")

    def test_the_cleanup_is_offered_and_installed_on_a_yes(self):
        system = FakeSystem()
        system.answers = [True]
        original = system.interactive

        def installs(*command):
            if command == ("make", "cleanup-install"):
                system.responses[("systemctl", "--user", "is-enabled")] = (0, "enabled\n")
            return original(*command)

        system.interactive = installs
        self.assertTrue(setup.run_step(system, setup.CLEANUP_STEP))
        self.assertIn(("make", "cleanup-install"), system.ran)
        self.assertIn("24 horas", system.output())

    def test_whisper_installs_when_wanted(self):
        system = FakeSystem()
        del system.files[setup.WHISPER_PYTHON]
        system.answers = [True]
        original = system.interactive

        def installs(*command):
            if command == ("make", "whisper-install"):
                system.files[setup.WHISPER_PYTHON] = ""
                system.responses[(str(setup.WHISPER_PYTHON), "-c")] = (0, "")
            return original(*command)

        system.interactive = installs
        self.assertTrue(setup.run_step(system, setup.WHISPER_STEP))
        self.assertIn(("make", "whisper-install"), system.ran)
        self.assertIn("não sai daqui", system.output())

    def test_whisper_is_optional_and_skipped_when_there(self):
        system = FakeSystem()
        del system.files[setup.WHISPER_PYTHON]
        system.answers = [False]
        self.assertTrue(setup.run_step(system, setup.WHISPER_STEP), "the install goes on")
        self.assertNotIn(("make", "whisper-install"), system.ran)
        self.assertIn("make whisper-install", system.output(), "and says how to do it later")
        there = FakeSystem()
        self.assertTrue(setup.run_step(there, setup.WHISPER_STEP))
        self.assertNotIn(("make", "whisper-install"), there.ran)

    def test_a_broken_whisper_environment_is_installed_again(self):
        system = FakeSystem()
        system.responses[(str(setup.WHISPER_PYTHON), "-c")] = (1, "ModuleNotFoundError")
        self.assertFalse(setup.whisper_ready(system), "faster-whisper does not import")

    def test_the_cleanup_is_optional(self):
        system = FakeSystem()
        system.answers = [False]
        self.assertTrue(setup.run_step(system, setup.CLEANUP_STEP), "the install goes on")
        self.assertNotIn(("make", "cleanup-install"), system.ran)
        self.assertIn("make cleanup-install", system.output(), "and says how to do it later")


class PhoneTest(unittest.TestCase):
    def test_wireless_pairing_falls_back_to_typing_the_address(self):
        system = FakeSystem()
        system.responses[("adb", "mdns", "services")] = (0, "List of discovered mdns services\n")
        system.texts = ["192.168.0.20:37123", "123456"]
        system.interactive_codes[("adb", "pair", "192.168.0.20:37123", "123456")] = 1
        self.assertFalse(setup.pair_wireless(system))
        self.assertIn(("adb", "pair", "192.168.0.20:37123", "123456"), system.ran)
        self.assertIn("roteadores", system.output())

    def test_wireless_pairing_uses_the_address_found_on_the_network(self):
        system = FakeSystem()
        system.responses[("adb", "mdns", "services")] = (
            0,
            "adb-A\t_adb-tls-pairing._tcp.\t192.168.0.20:37123\n",
        )
        system.texts = [""]
        self.assertFalse(setup.pair_wireless(system), "no code, no pairing")
        self.assertIn("192.168.0.20:37123", system.output())
        self.assertFalse(any(command[:2] == ("adb", "pair") for command in system.ran))

    def test_the_manual_help_covers_routers_and_the_cable(self):
        self.assertIn("isolamento", setup.PHONE_STEP.manual)
        self.assertIn("USB", setup.PHONE_STEP.manual)


class MainTest(unittest.TestCase):
    def done_machine(self) -> FakeSystem:
        system = FakeSystem()
        system.responses[("docker", "inspect")] = (0, "true\n")
        system.responses[("claude", "mcp", "get")] = (0, "desktop\n")
        system.responses[("systemctl", "--user", "is-enabled")] = (0, "enabled\n")
        system.responses[("docker", "exec")] = (0, "id  name\nabc phone\n")
        system.responses[("adb", "devices")] = (0, "List of devices attached\nUSB1\tdevice\n")
        system.responses[("adb", "-s")] = (0, "UsbFfs tcp:8084 localfilesystem:/x\n")
        system.files[setup.CHAT_UNIT] = "ExecStart=chat.py serve\n"
        system.files[setup.DATA_DIR / "totp.json"] = "{}"
        return system

    def test_running_again_on_a_finished_install_changes_nothing(self):
        system = self.done_machine()
        system.choices = [0]
        system.answers = [False]
        self.assertEqual(setup.main(system), 0)
        self.assertFalse([command for command in system.ran if command[0] in ("make", "sudo")])

    def fresh_machine_until_the_phone(self) -> FakeSystem:
        """Container and units done; the tools not registered; the phone's
        steps already done, so the run ends without real adb."""
        system = self.done_machine()
        system.responses[("claude", "mcp", "get")] = (1, "")
        system.responses[("systemctl", "--user", "is-enabled")] = (1, "disabled\n")
        return system

    def test_without_the_desktop_tools_the_install_goes_on_and_registers_nothing(self):
        system = self.fresh_machine_until_the_phone()
        system.choices = [0]
        # The notice: no; go on without: yes; switch on now: no.
        system.answers = [False, True, False]
        self.assertEqual(setup.main(system), 0)
        self.assertNotIn(("make", "mcp-register"), system.ran)
        self.assertNotIn(("make", "cleanup-install"), system.ran, "no screenshots, nothing to clean")
        self.assertIn("make mcp-register", system.output(), "says how to turn them on later")

    def test_accepting_the_notice_registers_the_tools_and_offers_the_cleanup(self):
        system = self.fresh_machine_until_the_phone()
        original = system.interactive

        def registers(*command):
            if command == ("make", "mcp-register"):
                system.responses[("claude", "mcp", "get")] = (0, "desktop\n")
            if command == ("make", "cleanup-install"):
                system.responses[("systemctl", "--user", "is-enabled")] = (0, "enabled\n")
            return original(*command)

        system.interactive = registers
        system.choices = [0]
        # The notice: yes; the cleanup: yes; switch on now: no.
        system.answers = [True, True, False]
        self.assertEqual(setup.main(system), 0)
        self.assertIn(("make", "mcp-register"), system.ran)
        self.assertIn(("make", "cleanup-install"), system.ran)

    def test_declining_everything_stops_the_install(self):
        system = self.fresh_machine_until_the_phone()
        system.choices = [0]
        system.answers = [False, False]
        self.assertEqual(setup.main(system), 1)
        self.assertNotIn(("make", "mcp-register"), system.ran)

    def test_the_chat_service_is_installed_after_its_notice_without_remote_control(self):
        system = self.done_machine()
        del system.files[setup.CHAT_UNIT]
        original = system.interactive

        def installs(*command):
            if command == ("make", "service-install"):
                system.files[setup.CHAT_UNIT] = "ExecStart=chat.py serve\n"
            return original(*command)

        system.interactive = installs
        system.choices = [0]
        # Install the services: yes; switch on now: no.
        system.answers = [True, False]
        self.assertEqual(setup.main(system), 0)
        self.assertIn(("make", "service-install"), system.ran)
        self.assertFalse([command for command in system.ran if "remote-control" in " ".join(command)])
        self.assertIn("o áudio passa pelo Google", system.output())
        self.assertIn("make remote-control-on", system.output(), "Remote Control is offered, not installed")

    def test_iphone_skips_the_local_way_and_points_to_the_domain(self):
        system = self.done_machine()
        system.programs.discard("adb")
        system.choices = [1]
        system.answers = [False]
        self.assertEqual(setup.main(system), 0)
        self.assertIn("iPhone", system.output())
        self.assertIn("cloudflare-access.md", system.output())
        self.assertFalse(any(command[0] == "adb" for command in system.ran))


if __name__ == "__main__":
    unittest.main()
