import { describe, expect, it } from "vitest";
import { parseInline, parseMarkdown } from "./markdown";

const text = (value: string) => ({ kind: "text", text: value });

describe("parseInline", () => {
  it("reads code, bold, italics and links", () => {
    expect(parseInline("roda `make check` **agora**, *rápido* e _já_")).toEqual([
      text("roda "),
      { kind: "code", text: "make check" },
      text(" "),
      { kind: "strong", children: [text("agora")] },
      text(", "),
      { kind: "em", children: [text("rápido")] },
      text(" e "),
      { kind: "em", children: [text("já")] },
    ]);
    expect(parseInline("[o PR](https://github.com/x/y/pull/4)")).toEqual([
      { kind: "link", href: "https://github.com/x/y/pull/4", children: [text("o PR")] },
    ]);
  });

  it("leaves Markdown inside code, and snake_case and lone stars, as written", () => {
    expect(parseInline("`**não**`")).toEqual([{ kind: "code", text: "**não**" }]);
    expect(parseInline("chat_view_file e 2 * 3 * 4")).toEqual([text("chat_view_file e 2 * 3 * 4")]);
  });

  it("makes links only to web addresses", () => {
    expect(parseInline("[clique](javascript:alert(1))")).toEqual([text("[clique](javascript:alert(1))")]);
  });
});

describe("parseMarkdown", () => {
  it("splits paragraphs, headings and quotes", () => {
    expect(parseMarkdown("## Feito\n\nlinha um\nlinha dois\n\n> citado\n> mais")).toEqual([
      { kind: "heading", level: 2, content: [text("Feito")] },
      { kind: "paragraph", content: [text("linha um\nlinha dois")] },
      { kind: "quote", content: [text("citado\nmais")] },
    ]);
  });

  it("reads lists, with lines that continue an item", () => {
    expect(parseMarkdown("- um\n  continua\n- **dois**\n\n1. primeiro\n2) segundo")).toEqual([
      {
        kind: "list",
        ordered: false,
        items: [[text("um\ncontinua")], [{ kind: "strong", children: [text("dois")] }]],
      },
      { kind: "list", ordered: true, items: [[text("primeiro")], [text("segundo")]] },
    ]);
  });

  it("keeps code blocks as written, even unfinished", () => {
    expect(parseMarkdown("antes\n```rust\nlet x = **y**;\n\n```\ndepois")).toEqual([
      { kind: "paragraph", content: [text("antes")] },
      { kind: "code", text: "let x = **y**;\n" },
      { kind: "paragraph", content: [text("depois")] },
    ]);
    expect(parseMarkdown("```\nmeio")).toEqual([{ kind: "code", text: "meio" }]);
  });

  it("reads tables", () => {
    expect(parseMarkdown("| A | B |\n| --- | :-: |\n| 1 | `2` |\n| 3 |\n\nfim")).toEqual([
      {
        kind: "table",
        head: [[text("A")], [text("B")]],
        rows: [[[text("1")], [{ kind: "code", text: "2" }]], [[text("3")]]],
      },
      { kind: "paragraph", content: [text("fim")] },
    ]);
  });

  it("is nothing for nothing", () => {
    expect(parseMarkdown("")).toEqual([]);
    expect(parseMarkdown("\n\n")).toEqual([]);
  });
});
