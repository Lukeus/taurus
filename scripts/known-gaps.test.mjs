// docs/known-gaps.md stays a list with a way off it: every entry starts with
// a label that says what would close it. The labels and the rules behind them
// are at the top of that page.
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

const LABELS = ["limit", "backlog", "unverified", "measured"];
const page = readFileSync(
  join(dirname(fileURLToPath(import.meta.url)), "..", "docs", "known-gaps.md"),
  "utf8",
);

// Every `## ` section except the rules is a group of entries. Each top-level
// list item in one is an entry, running on through its indented lines.
const sections = page
  .split(/^## /m)
  .slice(1)
  .map((chunk) => {
    const [heading, ...rest] = chunk.split("\n");
    const items = [];
    for (const line of rest) {
      if (line.startsWith("- ")) items.push(line);
      else if (items.length && line.startsWith("  ")) items[items.length - 1] += `\n${line}`;
    }
    return { heading, items };
  })
  .filter((section) => section.heading !== "How this list works");
const entries = sections.flatMap((section) =>
  section.items.map((text) => ({
    section: section.heading,
    line: text.split("\n")[0],
    label: text.match(/^- `([a-z]+)` \*\*/)?.[1],
    title: text.match(/\*\*([\s\S]+?)\*\*/)?.[1].replace(/\s+/g, " "),
  })),
);

describe("known gaps", () => {
  it("has entries, grouped under sections", () => {
    expect(sections.length).toBeGreaterThan(0);
    expect(entries.length).toBeGreaterThan(0);
  });

  it("starts every entry with a label that says how it closes", () => {
    const bad = entries
      .filter(({ label }) => !LABELS.includes(label))
      .map(({ section, line }) => `${section}: ${line}`);
    expect(bad, `labels are ${LABELS.join(", ")}`).toEqual([]);
  });

  it("gives every entry a title of its own, since that's how it's cited", () => {
    const titles = entries.map(({ title }) => title);
    expect(titles.filter((title) => !title)).toEqual([]);
    const repeated = titles.filter((title, i) => titles.indexOf(title) !== i);
    expect(repeated).toEqual([]);
  });
});
