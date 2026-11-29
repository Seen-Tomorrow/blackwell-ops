import { describe, expect, it } from "vitest";
import { parseMarkdownBlocks } from "./HarnessMarkdown";

describe("parseMarkdownBlocks", () => {
  it("parses headings, paragraphs, lists, code fences, and GFM tables", () => {
    const md = [
      "## Summary",
      "",
      "Here are the files:",
      "",
      "| Size | File |",
      "|---|---|",
      "| 3.3 GB | `cuda.exe` |",
      "| 1.0 GB | `driver.zip` |",
      "",
      "```powershell",
      "Get-ChildItem",
      "```",
      "",
      "- Item one",
      "- Item two",
    ].join("\n");

    const blocks = parseMarkdownBlocks(md);
    expect(blocks[0]).toEqual({ type: "heading", level: 2, text: "Summary" });
    expect(blocks[1]).toEqual({ type: "paragraph", text: "Here are the files:" });
    expect(blocks[2]).toEqual({
      type: "table",
      headers: ["Size", "File"],
      rows: [
        ["3.3 GB", "`cuda.exe`"],
        ["1.0 GB", "`driver.zip`"],
      ],
    });
    expect(blocks[3]).toEqual({ type: "code", lang: "powershell", code: "Get-ChildItem" });
    expect(blocks[4]).toEqual({ type: "ul", items: ["Item one", "Item two"] });
  });
});
