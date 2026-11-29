import { readdirSync, readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

/*
 * The grammar in `Tabs.tsx` holds only while it is the one place that spells
 * it. Seven tab rows drifted into seven looks because each wrote its own
 * `role="tab"`, its own arrow keys and its own idea of selected; a new one
 * written the same way would be the eighth.
 */

const SRC = new URL("../", import.meta.url);

/** Every component under `src`, as a path relative to it. */
function sources(dir = SRC, prefix = ""): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
    if (entry.isDirectory()) {
      return sources(new URL(`${entry.name}/`, dir), `${prefix}${entry.name}/`);
    }
    return entry.name.endsWith(".tsx") && !entry.name.includes(".test.")
      ? [`${prefix}${entry.name}`]
      : [];
  });
}

const read = (path: string) => readFileSync(new URL(path, SRC), "utf8");

describe("the choosing grammar", () => {
  it("finds the components it is meant to be checking", () => {
    expect(sources().length).toBeGreaterThan(60);
  });

  it("lets only Tabs.tsx draw a tab or a radio", () => {
    const strays = sources()
      .filter((file) => file !== "components/Tabs.tsx")
      .filter((file) => /role=["{]["`]?(tab|tablist|radio|radiogroup)["`]?[}"]/.test(read(file)));
    expect(strays).toEqual([]);
  });

  it("leaves no pill behind as a command or a choice", () => {
    // A pill was both — "Ask about this" and "Columns" in the same shape — which
    // is what the grammar exists to undo. A command is `compact`; a choice is a
    // `Segmented` or `Chips`.
    const strays = sources().filter((file) =>
      /className=\{?[`"][^`"]*\bpill\b/.test(read(file)),
    );
    expect(strays).toEqual([]);
  });
});
