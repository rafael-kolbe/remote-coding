// Claude's answers are Markdown. This reads the part of it Claude uses
// (paragraphs, headings, lists, code blocks, tables, and inside a line code,
// bold, italics and links) into plain data; chat-view.ts builds the elements
// from it with text nodes only, so nothing in an answer can become HTML.
// Anything else stays as written, which still reads fine.

export type Inline =
  | { kind: "text"; text: string }
  | { kind: "code"; text: string }
  | { kind: "strong"; children: Inline[] }
  | { kind: "em"; children: Inline[] }
  | { kind: "link"; href: string; children: Inline[] };

export type Block =
  | { kind: "paragraph"; content: Inline[] }
  | { kind: "heading"; level: number; content: Inline[] }
  | { kind: "list"; ordered: boolean; items: Inline[][] }
  | { kind: "code"; text: string }
  | { kind: "quote"; content: Inline[] }
  | { kind: "table"; head: Inline[][]; rows: Inline[][][] };

const FENCE = /^\s*(```|~~~)/;
const HEADING = /^(#{1,6})\s+(.*)$/;
const BULLET = /^\s*[-*+]\s+(.*)$/;
const NUMBERED = /^\s*\d+[.)]\s+(.*)$/;
const QUOTE = /^\s*>\s?(.*)$/;
const TABLE_RULE = /^\s*\|?\s*:?-+:?\s*(\|\s*:?-+:?\s*)*\|?\s*$/;

function cells(line: string): string[] {
  return line
    .trim()
    .replace(/^\|/, "")
    .replace(/\|$/, "")
    .split("|")
    .map((cell) => cell.trim());
}

/** The blocks of a Markdown text. An unfinished code block (the answer is
 * still being written) runs to the end. */
export function parseMarkdown(text: string): Block[] {
  const lines = text.replace(/\r\n?/g, "\n").split("\n");
  const blocks: Block[] = [];
  let paragraph: string[] = [];
  const flush = (): void => {
    if (paragraph.length > 0) blocks.push({ kind: "paragraph", content: parseInline(paragraph.join("\n")) });
    paragraph = [];
  };

  for (let i = 0; i < lines.length; i++) {
    const line = lines[i] ?? "";
    const fence = FENCE.exec(line);
    if (fence !== null) {
      flush();
      const code: string[] = [];
      i++;
      while (i < lines.length && !(lines[i] ?? "").trimStart().startsWith(fence[1] ?? "```")) {
        code.push(lines[i] ?? "");
        i++;
      }
      blocks.push({ kind: "code", text: code.join("\n") });
      continue;
    }
    if (line.trim() === "") {
      flush();
      continue;
    }
    const heading = HEADING.exec(line);
    if (heading !== null) {
      flush();
      blocks.push({ kind: "heading", level: heading[1]?.length ?? 1, content: parseInline(heading[2] ?? "") });
      continue;
    }
    const next = lines[i + 1];
    if (line.includes("|") && next !== undefined && TABLE_RULE.test(next) && next.includes("-")) {
      flush();
      const head = cells(line).map(parseInline);
      const rows: Inline[][][] = [];
      i += 2;
      while (i < lines.length && (lines[i] ?? "").includes("|") && (lines[i] ?? "").trim() !== "") {
        rows.push(cells(lines[i] ?? "").map(parseInline));
        i++;
      }
      i--;
      blocks.push({ kind: "table", head, rows });
      continue;
    }
    const bullet = BULLET.exec(line);
    const numbered = bullet === null ? NUMBERED.exec(line) : null;
    if (bullet !== null || numbered !== null) {
      flush();
      const ordered = bullet === null;
      const pattern = ordered ? NUMBERED : BULLET;
      const items: Inline[][] = [];
      let item = (bullet ?? numbered)?.[1] ?? "";
      // Lines indented under an item continue it.
      for (i++; i < lines.length; i++) {
        const following = lines[i] ?? "";
        const another = pattern.exec(following);
        if (another !== null) {
          items.push(parseInline(item));
          item = another[1] ?? "";
        } else if (/^\s+\S/.test(following) && !FENCE.test(following)) {
          item += `\n${following.trim()}`;
        } else {
          break;
        }
      }
      items.push(parseInline(item));
      i--;
      blocks.push({ kind: "list", ordered, items });
      continue;
    }
    const quote = QUOTE.exec(line);
    if (quote !== null) {
      flush();
      const quoted = [quote[1] ?? ""];
      while (i + 1 < lines.length && QUOTE.test(lines[i + 1] ?? "")) {
        i++;
        quoted.push(QUOTE.exec(lines[i] ?? "")?.[1] ?? "");
      }
      blocks.push({ kind: "quote", content: parseInline(quoted.join("\n")) });
      continue;
    }
    paragraph.push(line);
  }
  flush();
  return blocks;
}

/** Code first (nothing inside it is Markdown), then links, bold, italics. */
const INLINE = /`([^`\n]+)`|\[([^\]\n]+)\]\((https?:\/\/[^)\s]+)\)|\*\*(.+?)\*\*|__(.+?)__|\*([^*\s](?:[^*]*[^*\s])?)\*|(?<![\w])_([^_\s](?:[^_]*[^_\s])?)_(?![\w])/s;

/** The pieces of one line or paragraph. Links only to http(s) addresses:
 * an answer cannot make a link run anything. */
export function parseInline(text: string): Inline[] {
  const found: Inline[] = [];
  let rest = text;
  while (rest !== "") {
    const match = INLINE.exec(rest);
    if (match === null) {
      found.push({ kind: "text", text: rest });
      break;
    }
    if (match.index > 0) found.push({ kind: "text", text: rest.slice(0, match.index) });
    const [whole, code, label, href, bold, boldAlt, em, emAlt] = match;
    if (code !== undefined) found.push({ kind: "code", text: code });
    else if (label !== undefined && href !== undefined) found.push({ kind: "link", href, children: parseInline(label) });
    else if (bold !== undefined || boldAlt !== undefined)
      found.push({ kind: "strong", children: parseInline(bold ?? boldAlt ?? "") });
    else found.push({ kind: "em", children: parseInline(em ?? emAlt ?? "") });
    rest = rest.slice(match.index + whole.length);
  }
  return found;
}
