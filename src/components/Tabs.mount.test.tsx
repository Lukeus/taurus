// @vitest-environment jsdom
//
// The three choosing controls are what every tab row and mode switch in the
// app is now built from, so the promises they make to a keyboard and a screen
// reader are made here once — and broken here once, if they break.
import { act, useState } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { Chips, Segmented, Tab, TabList, type Choice } from "./Tabs";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT =
  true;

let host: HTMLDivElement;
let root: Root;
beforeEach(() => {
  host = document.createElement("div");
  document.body.appendChild(host);
  root = createRoot(host);
});
afterEach(() => {
  act(() => root.unmount());
  document.body.innerHTML = "";
});

const MODES: Choice<string>[] = [
  { value: "write", label: "Write" },
  { value: "split", label: "Split", disabled: true },
  { value: "read", label: "Read" },
];

function Modes({ tabs, onChange }: { tabs?: boolean; onChange?: (v: string) => void }) {
  const [value, setValue] = useState("write");
  return (
    <Segmented
      label="How to show it"
      tabs={tabs}
      value={value}
      options={MODES}
      onChange={(v) => {
        setValue(v);
        onChange?.(v);
      }}
    />
  );
}

const items = (role: string) => [...host.querySelectorAll<HTMLButtonElement>(`[role="${role}"]`)];
const press = (key: string) =>
  act(() => {
    document.activeElement!.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true }));
  });

describe("a segmented control", () => {
  it("is a radio group that says which one is checked", () => {
    act(() => root.render(<Modes />));
    expect(host.querySelector('[role="radiogroup"]')?.getAttribute("aria-label")).toBe(
      "How to show it",
    );
    expect(items("radio").map((b) => b.getAttribute("aria-checked"))).toEqual([
      "true",
      "false",
      "false",
    ]);
  });

  it("is reached by Tab once, on the chosen one, and moved through by the arrows", () => {
    const onChange = vi.fn();
    act(() => root.render(<Modes onChange={onChange} />));
    expect(items("radio").map((b) => b.tabIndex)).toEqual([0, -1, -1]);

    act(() => items("radio")[0].focus());
    press("ArrowRight");
    // Split is disabled, so the arrow steps over it rather than landing there.
    expect(onChange).toHaveBeenLastCalledWith("read");
    expect(document.activeElement?.textContent).toBe("Read");
    expect(items("radio").map((b) => b.tabIndex)).toEqual([-1, -1, 0]);

    press("Home");
    expect(onChange).toHaveBeenLastCalledWith("write");
    press("End");
    expect(onChange).toHaveBeenLastCalledWith("read");
  });

  it("is a tablist instead when picking one swaps the panel under it", () => {
    act(() => root.render(<Modes tabs />));
    expect(host.querySelector('[role="tablist"]')).not.toBeNull();
    expect(items("radio")).toEqual([]);
    expect(items("tab").map((b) => b.getAttribute("aria-selected"))).toEqual([
      "true",
      "false",
      "false",
    ]);
    expect(items("tab")[0].hasAttribute("aria-checked")).toBe(false);
  });

  it("points every option at the panel it controls", () => {
    act(() =>
      root.render(
        <Segmented label="View" tabs controls="the-panel" value="a" onChange={() => {}} options={[
          { value: "a", label: "A" },
          { value: "b", label: "B" },
        ]} />,
      ),
    );
    expect(items("tab").map((b) => b.getAttribute("aria-controls"))).toEqual([
      "the-panel",
      "the-panel",
    ]);
  });

  it("names an option whose label is only an icon", () => {
    act(() =>
      root.render(
        <Segmented label="Theme" value="dark" onChange={() => {}} options={[
          { value: "dark", label: <svg />, name: "Dark theme" },
        ]} />,
      ),
    );
    expect(items("radio")[0].getAttribute("aria-label")).toBe("Dark theme");
  });
});

describe("chips", () => {
  it("draw a count beside the name, and with nothing chosen Tab lands on the first", () => {
    act(() =>
      root.render(
        <Chips label="Which skills" value={null} onChange={() => {}} options={[
          { value: "all", label: "All", count: 3 },
          { value: "project", label: "This project", count: 1 },
        ]} />,
      ),
    );
    expect(items("radio").map((b) => b.textContent)).toEqual(["All3", "This project1"]);
    expect(items("radio").map((b) => b.tabIndex)).toEqual([0, -1]);
  });
});

describe("a row of tabs", () => {
  function Files({ onClose }: { onClose?: (name: string) => void }) {
    const [open, setOpen] = useState("a.rs");
    return (
      <TabList label="Open files" layout={open}>
        {["a.rs", "b.rs"].map((name) => (
          <Tab
            key={name}
            selected={open === name}
            onSelect={() => setOpen(name)}
            trailing={
              <button aria-label={`Close ${name}`} onClick={() => onClose?.(name)}>
                ✕
              </button>
            }
          >
            {name}
          </Tab>
        ))}
      </TabList>
    );
  }

  it("keeps the tab role on the name when the tab also holds a close button", () => {
    act(() => root.render(<Files />));
    expect(items("tab").map((b) => b.textContent)).toEqual(["a.rs", "b.rs"]);
    // The close button is not a tab, so the arrows never land on it.
    expect(host.querySelector('[aria-label="Close a.rs"]')?.getAttribute("role")).toBeNull();
    // The box around both wears the selection.
    expect(host.querySelector(".tab.on")?.textContent).toContain("a.rs");
  });

  it("moves with the arrows and carries the marker that glides to the selection", () => {
    act(() => root.render(<Files />));
    act(() => items("tab")[0].focus());
    press("ArrowRight");
    expect(items("tab").map((b) => b.getAttribute("aria-selected"))).toEqual(["false", "true"]);
    expect(host.querySelectorAll('[role="tablist"] > .glide')).toHaveLength(1);
  });

  it("lays a column of sections out without a marker", () => {
    act(() =>
      root.render(
        <TabList label="Settings" layout="a" variant="nav">
          <Tab selected onSelect={() => {}}>
            A
          </Tab>
        </TabList>,
      ),
    );
    const list = host.querySelector('[role="tablist"]')!;
    expect(list.getAttribute("aria-orientation")).toBe("vertical");
    expect(list.classList.contains("nav-list")).toBe(true);
    expect(list.querySelector(".glide")).toBeNull();
  });
});
