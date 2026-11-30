import { describe as suite, expect, it } from "vitest";

import {
  describe,
  fromView,
  mermaid,
  outline,
  plan,
  type FlowEnd,
  type FlowInput,
  type FlowNodeIn,
} from "./flow";
import type { TranscriptView } from "./api";

type FlowView = Extract<TranscriptView, { type: "flow" }>;

const view = (patch: Partial<FlowView> = {}): FlowView => ({
  type: "flow",
  title: "How a request reaches the database",
  caption: null,
  stages: [
    { name: "Edge", nodes: [{ label: "Client", note: null }] },
    {
      name: "Service",
      nodes: [
        { label: "API", note: "axum" },
        { label: "Worker", note: null },
      ],
    },
    { name: null, nodes: [{ label: "Postgres", note: null }] },
  ],
  edges: [
    { from: "Client", to: "API", label: "POST /orders" },
    { from: "API", to: "Postgres", label: "insert" },
  ],
  ...patch,
});

/** The layout of a `show_flow` payload, which is what most of these are about. */
const layout = (patch: Partial<FlowView> = {}) => plan(fromView(view(patch)));

suite("laying out a flow diagram", () => {
  it("puts each stage in its own column, left to right", () => {
    const { boxes } = layout();
    const client = boxes.find((b) => b.label === "Client")!;
    const api = boxes.find((b) => b.label === "API")!;
    const postgres = boxes.find((b) => b.label === "Postgres")!;
    expect(client.x).toBeLessThan(api.x);
    expect(api.x).toBeLessThan(postgres.x);
  });

  it("stacks a stage's nodes and centres it against the tallest", () => {
    // Otherwise a stage with one node hangs off the top while its neighbour
    // fills the height, and the picture reads as though it starts halfway up.
    const { boxes, height } = layout();
    const api = boxes.find((b) => b.label === "API")!;
    const worker = boxes.find((b) => b.label === "Worker")!;
    const client = boxes.find((b) => b.label === "Client")!;
    expect(worker.y).toBeGreaterThan(api.y);

    const columnMiddle = (api.y + worker.y + worker.height) / 2;
    expect(Math.abs(client.y + client.height / 2 - columnMiddle)).toBeLessThan(2);
    expect(height).toBeGreaterThan(worker.y + worker.height);
  });

  it("widens a column to fit its longest label rather than clipping it", () => {
    const narrow = layout();
    const wide = layout({
      stages: [
        { name: "Edge", nodes: [{ label: "AVeryLongComponentName", note: null }] },
        ...view().stages.slice(1),
      ],
    });
    expect(wide.boxes[0].width).toBeGreaterThan(narrow.boxes[0].width);
  });

  it("curves a forward edge from one box's right face to the next box's left", () => {
    const { boxes, arrows } = layout();
    const client = boxes.find((b) => b.label === "Client")!;
    const [first] = arrows;
    expect(first.back).toBe(false);
    expect(first.path.startsWith(`M ${client.x + client.width}`)).toBe(true);
    expect(first.path).toContain("C");
  });

  it("drops an edge to an earlier stage below every box", () => {
    // Run straight it would lie along the forward edge it is the return path
    // for, which is the one thing a workflow diagram must not do.
    const { boxes, arrows, height } = layout({
      edges: [
        { from: "Client", to: "API", label: null },
        { from: "Postgres", to: "Client", label: "cached" },
      ],
    });
    const loop = arrows[1];
    const lowest = Math.max(...boxes.map((b) => b.y + b.height));

    expect(loop.back).toBe(true);
    expect(loop.path).toContain("V");
    // And the drawing grew to hold it, rather than clipping the loop away.
    expect(loop.extent.bottom).toBeGreaterThan(lowest);
    expect(height).toBeGreaterThan(loop.extent.bottom);
  });

  it("measures a bottom run from the deepest box, not from its own two", () => {
    // Its own two boxes is what a three-stage diagram gets away with. Here the
    // loop joins two single-node columns either side of a tall one, and
    // measured from its own ends it would run straight through the tall one.
    const { boxes, arrows } = layout({
      stages: [
        { name: null, nodes: [{ label: "Client", note: null }] },
        {
          name: null,
          nodes: [
            { label: "A", note: null },
            { label: "B", note: null },
            { label: "C", note: null },
          ],
        },
        { name: null, nodes: [{ label: "Postgres", note: null }] },
      ],
      edges: [{ from: "Postgres", to: "Client", label: null }],
    });
    const [loop] = arrows;
    const deepest = Math.max(...boxes.map((b) => b.y + b.height));
    const run = Number(/V (\d+(?:\.\d+)?) H/.exec(loop.path)![1]);
    expect(run).toBeGreaterThan(deepest);
  });

  it("gives two bottom runs that overlap their own lanes", () => {
    // The defect this is about is invisible on a small diagram and constant on
    // a large one: both runs used to drop the same distance, so they shared a y
    // and their labels landed on top of each other.
    const { arrows } = layout({
      edges: [
        { from: "Postgres", to: "Client", label: "cached" },
        { from: "Worker", to: "Client", label: "retry" },
      ],
    });
    const runs = arrows.map((a) => Number(/V (\d+(?:\.\d+)?) H/.exec(a.path)![1]));
    expect(runs[0]).not.toBe(runs[1]);
    // Far enough apart that a label hanging under the upper one clears the
    // lower one.
    expect(Math.abs(runs[0] - runs[1])).toBeGreaterThanOrEqual(20);
  });

  it("shares one lane between two bottom runs that do not overlap", () => {
    // Four stages, and two return paths that cover different halves. Pushing
    // the second one deeper would make the drawing taller for nothing.
    const { arrows } = plan({
      title: "t",
      stages: [
        { nodes: [{ key: "a", label: "A" }] },
        { nodes: [{ key: "b", label: "B" }] },
        { nodes: [{ key: "c", label: "C" }] },
        { nodes: [{ key: "d", label: "D" }] },
      ],
      edges: [
        { from: "b", to: "a" },
        { from: "d", to: "c" },
      ],
    });
    const runs = arrows.map((a) => Number(/V (\d+(?:\.\d+)?) H/.exec(a.path)![1]));
    expect(runs[0]).toBe(runs[1]);
  });

  it("routes an edge inside one stage around the side, not underneath", () => {
    // Both boxes share a column, so "down, across, up" has no across — the
    // line would go down and come straight back over itself.
    const { boxes, arrows, overhang } = layout({
      edges: [{ from: "Worker", to: "API", label: "retry" }],
    });
    const worker = boxes.find((b) => b.label === "Worker")!;
    const [loop] = arrows;

    // Routed around the side, and drawn as an ordinary arrow: two boxes at the
    // same depth are as often a step apart as a retry apart, and the dash would
    // be claiming to know which.
    expect(loop.back).toBe(false);
    expect(loop.path.startsWith(`M ${worker.x} `)).toBe(true);
    expect(loop.extent.bottom).toBe(0);
    // Nothing to shift: this loop is in the second column and reaches into the
    // gap before it, which is already there.
    expect(overhang).toBe(0);
  });

  it("steps a second side loop in the same column further out", () => {
    const { arrows } = plan({
      title: "t",
      stages: [
        {
          nodes: [
            { key: "a", label: "A" },
            { key: "b", label: "B" },
            { key: "c", label: "C" },
          ],
        },
        { nodes: [{ key: "d", label: "D" }] },
      ],
      edges: [
        { from: "c", to: "a" },
        { from: "b", to: "a" },
      ],
    });
    const outs = arrows.map((a) => Number(/H (-?\d+(?:\.\d+)?) V/.exec(a.path)![1]));
    expect(outs[0]).not.toBe(outs[1]);
  });

  it("leaves a side loop in another column alone", () => {
    // Two columns each with a loop of their own. They cannot collide, and
    // pushing the second one out past a column it never touches would say they
    // could.
    const { arrows, boxes } = plan({
      title: "t",
      stages: [
        {
          nodes: [
            { key: "a", label: "A" },
            { key: "b", label: "B" },
          ],
        },
        {
          nodes: [
            { key: "c", label: "C" },
            { key: "d", label: "D" },
          ],
        },
      ],
      edges: [
        { from: "b", to: "a" },
        { from: "d", to: "c" },
      ],
    });
    const [first, second] = arrows;
    const out = (a: typeof first) => Number(/H (-?\d+(?:\.\d+)?) V/.exec(a.path)![1]);
    // Each sits the same distance to the left of its own column.
    expect(boxes[0].x - out(first)).toBe(boxes[2].x - out(second));
  });

  it("rings a self-edge over the top of its box", () => {
    // The route that used to be wrong. A box and itself share a stage, so this
    // took the side route, where both ends are at the same height — 22px out
    // and straight back over itself, drawn as a flat spike.
    const { boxes, arrows } = layout({
      edges: [{ from: "Worker", to: "Worker", label: "poll" }],
    });
    const worker = boxes.find((b) => b.label === "Worker")!;
    const [ring] = arrows;

    expect(ring.back).toBe(true);
    // Leaves and re-enters the top face, at two different x.
    const [, outX, topY, backX] =
      /M (-?[\d.]+) [\d.]+ V (-?[\d.]+) H (-?[\d.]+) V/.exec(ring.path)!;
    expect(Number(outX)).toBeGreaterThan(Number(backX));
    expect(Number(topY)).toBeLessThan(worker.y);
    // And clears the stage headings, which is the whole reason the ring goes
    // above rather than below.
    expect(Number(topY)).toBeGreaterThan(14);
    // The head points back down into the box.
    expect(ring.head).toContain(`M ${backX} ${worker.y}`);
  });

  it("keeps a self-edge's label beside the ring and makes room for it", () => {
    // Centred above, a label on the top box of a named stage sits in the stage
    // heading's own line.
    const { arrows, width } = layout({
      stages: [
        { name: "Edge", nodes: [{ label: "Client", note: null }] },
        { name: "Service", nodes: [{ label: "API", note: null }] },
      ],
      edges: [{ from: "API", to: "API", label: "a good long label" }],
    });
    const [ring] = arrows;
    expect(ring.labelAt.anchor).toBe("start");
    expect(ring.extent.right).toBeGreaterThan(0);
    expect(width).toBeGreaterThan(ring.extent.right);
  });

  it("shifts the drawing when a loop reaches left of the first column", () => {
    // The one case where the boxes are not the leftmost thing in the picture.
    // Sized to them alone, the loop would be cut off at the edge.
    const { overhang, boxes } = layout({
      stages: [
        {
          name: "Edge",
          nodes: [
            { label: "Client", note: null },
            { label: "Retrier", note: null },
          ],
        },
        { name: "Service", nodes: [{ label: "API", note: null }] },
      ],
      edges: [
        { from: "Client", to: "API", label: null },
        { from: "Retrier", to: "Client", label: "back off" },
      ],
    });
    expect(overhang).toBeGreaterThan(0);
    // And the boxes are still where the layout put them; the shift is applied
    // when the drawing is placed, not baked into every coordinate.
    expect(boxes[0].x).toBeGreaterThan(0);
  });

  it("drops an edge naming a node that does not exist", () => {
    const { arrows } = layout({
      edges: [
        { from: "Client", to: "Ghost", label: null },
        { from: "Client", to: "API", label: "POST /orders" },
      ],
    });
    expect(arrows).toHaveLength(1);
    expect(arrows[0].label).toBe("POST /orders");
  });

  it("only heads the stages that were named", () => {
    const { headings } = layout();
    expect(headings.map((h) => h.name)).toEqual(["Edge", "Service"]);
  });

  it("draws nothing for a diagram with no nodes", () => {
    // Refused by the tool and by the reader, so this is only reachable from a
    // transcript written by some other build. Zero beats a negative width.
    const empty = plan({ title: "t", stages: [], edges: [] });
    expect(empty).toEqual({
      width: 0,
      height: 0,
      boxes: [],
      headings: [],
      arrows: [],
      overhang: 0,
    });
    expect(plan({ title: "t", stages: [{ nodes: [] }], edges: [] }).width).toBe(0);
  });
});

suite("a node's key and its label", () => {
  const twins: FlowInput = {
    title: "Two of them",
    stages: [
      { nodes: [{ key: "a", label: "User" }] },
      { nodes: [{ key: "b", label: "User" }] },
    ],
    edges: [{ from: "a", to: "b", label: "syncs to" }],
  };

  it("keeps two nodes that read the same apart", () => {
    // `show_flow` refuses a duplicate label, because there the label *is* the
    // identity. Mermaid has ids, and `a["User"]` and `b["User"]` are two boxes.
    const { boxes, arrows } = plan(twins);
    expect(boxes.map((b) => b.label)).toEqual(["User", "User"]);
    expect(boxes[0].x).not.toBe(boxes[1].x);
    expect(arrows).toHaveLength(1);
    expect(arrows[0].back).toBe(false);
  });

  it("names both by their label when describing them", () => {
    expect(describe(twins)).toContain("User to User, syncs to");
  });

  it("aliases by key when emitting Mermaid, so the two survive the round trip", () => {
    const text = mermaid(twins);
    expect(text).toContain('n0["User"]');
    expect(text).toContain('n1["User"]');
    expect(text).toContain("n0 -->|syncs to| n1");
  });

  it("is the label for a show_flow payload", () => {
    const input = fromView(view());
    expect(input.stages[0].nodes[0]).toEqual({
      key: "Client",
      label: "Client",
      note: null,
    });
  });
});

suite("copying a flow as Mermaid", () => {
  it("carries the stages across as subgraphs", () => {
    // Without them Mermaid re-infers a layout and loses the one thing this
    // payload actually knows.
    const text = mermaid(fromView(view()));
    expect(text.startsWith("flowchart LR")).toBe(true);
    expect(text).toContain("subgraph s0[Edge]");
    expect(text).toContain("subgraph s1[Service]");
  });

  it("aliases nodes so a label with a space cannot break the parse", () => {
    const text = mermaid(
      fromView(
        view({
          stages: [
            { name: null, nodes: [{ label: "Order Store", note: null }] },
            { name: null, nodes: [{ label: "API", note: null }] },
          ],
          edges: [{ from: "Order Store", to: "API", label: "reads" }],
        }),
      ),
    );
    expect(text).toContain('n0["Order Store"]');
    expect(text).toContain("n0 -->|reads| n1");
  });

  it("keeps a node's note on a second line", () => {
    expect(mermaid(fromView(view()))).toContain('["API<br/>axum"]');
  });
});

suite("describing a flow for a screen reader", () => {
  it("names the stages and then the connections", () => {
    const text = describe(fromView(view()));
    expect(text).toContain("Edge: Client");
    expect(text).toContain("Service: API, Worker");
    // An unnamed stage still says which depth it is.
    expect(text).toContain("Stage 3: Postgres");
    expect(text).toContain("Client to API, POST /orders");
  });
});

/** One stage per node, joined left to right — enough to put a shape on screen. */
function shaped(nodes: FlowNodeIn[], edges: FlowInput["edges"] = []): FlowInput {
  return {
    title: "Shapes",
    stages: nodes.map((node) => ({ name: null, nodes: [node] })),
    edges,
  };
}

/** What the layout assumes a label is wide, so the tests check its own claim. */
const estimate = (text: string, size: number) => text.length * size * 0.6;

suite("drawing a node's shape", () => {
  it("draws a plain box as the rectangle it always was", () => {
    const { boxes } = layout();
    expect(boxes.every((box) => box.shape === "box")).toBe(true);
    expect(boxes.map(outline)).toEqual(boxes.map(() => null));
  });

  it("widens a diamond until its label fits across it", () => {
    // A diamond narrows to a point at the top and bottom, so a label that fits
    // a box of the same width runs out through its sides.
    const label = "Is it cached?";
    const [box, diamond] = plan(
      shaped([
        { key: "a", label },
        { key: "b", label, shape: "diamond" },
      ]),
    ).boxes;
    expect(diamond.width).toBeGreaterThan(box.width);

    // Across the diamond at the height the label's ink reaches, which is
    // about 8px off the centre line.
    const half = diamond.height / 2;
    const across = diamond.width * (1 - 8 / half);
    expect(across).toBeGreaterThan(estimate(label, 12.5));
  });

  it("widens a diamond with a note more, because its label rides high", () => {
    const [plain, noted] = plan(
      shaped([
        { key: "a", label: "Retry?", shape: "diamond" },
        { key: "b", label: "Retry?", note: "x3", shape: "diamond" },
      ]),
    ).boxes;
    expect(noted.width).toBeGreaterThan(plain.width);
    // The label's ink starts 12px below the top, 14px off the centre line.
    const half = noted.height / 2;
    const across = noted.width * (1 - (half - 12) / half);
    expect(across).toBeGreaterThan(estimate("Retry?", 12.5));
  });

  it("widens a long ellipse a little, and leaves a leaning shape alone", () => {
    // An ellipse is nearly full width 8px off its centre line, so the box's
    // own margin covers it until the label gets long.
    const label = "A label long enough to need it";
    const boxes = plan(
      shaped([
        { key: "a", label },
        { key: "b", label, shape: "circle" },
        { key: "c", label, shape: "lean-right" },
        { key: "d", label, shape: "hexagon" },
        { key: "e", label, shape: "subroutine" },
      ]),
    ).boxes;
    const widths = boxes.map((box) => box.width);
    expect(widths[1]).toBeGreaterThan(widths[0]);
    const half = boxes[1].height / 2;
    const across = boxes[1].width * Math.sqrt(1 - (8 / half) ** 2);
    expect(across).toBeGreaterThan(estimate(label, 12.5));
    expect(widths[2]).toBe(widths[0]);
    expect(widths[3]).toBe(widths[0]);
    // A subroutine's inner bars take room from both sides.
    expect(widths[4]).toBeGreaterThan(widths[0]);
  });

  it("meets the box where the arrows end, whatever the shape", () => {
    // A forward arrow lands on the left edge's midpoint and leaves the right
    // one; an outline that misses those points leaves the head in mid-air.
    for (const shape of ["diamond", "hexagon", "flag"] as const) {
      const [box] = plan(shaped([{ key: "a", label: "Decide", shape }])).boxes;
      const d = outline(box)!.outline;
      const midY = box.y + box.height / 2;
      expect(d, shape).toContain(`${box.x} ${midY}`);
      if (shape !== "flag") {
        expect(d, shape).toContain(`${box.x + box.width} ${midY}`);
      }
    }
    // A leaning side crosses the box edge at mid-height: half its lean inside
    // at one corner and half outside at the other.
    for (const shape of ["lean-right", "trapezoid"] as const) {
      const [box] = plan(shaped([{ key: "a", label: "Decide", shape }])).boxes;
      expect(outline(box)!.outline, shape).toContain(`${box.x - 5} ${box.y + box.height}`);
      expect(outline(box)!.outline, shape).toContain(`${box.x + 5} ${box.y}`);
    }
  });

  it("draws the lines a shape carries over itself", () => {
    const boxes = plan(
      shaped([
        { key: "a", label: "db", shape: "cylinder" },
        { key: "b", label: "call", shape: "subroutine" },
        { key: "c", label: "end", shape: "double-circle" },
        { key: "d", label: "go", shape: "stadium" },
      ]),
    ).boxes;
    expect(boxes.map((box) => outline(box)!.detail.length)).toEqual([1, 2, 1, 0]);
  });

  it("copies a shape back out as the brackets it was read from", () => {
    const text = mermaid(
      shaped([
        { key: "a", label: "Cached?", shape: "diamond" },
        { key: "b", label: "Store", shape: "cylinder" },
        { key: "c", label: "Plain" },
      ]),
    );
    expect(text).toContain('n0{"Cached?"}');
    expect(text).toContain('n1[("Store")]');
    expect(text).toContain('n2["Plain"]');
  });
});

suite("ending an arrow", () => {
  const ends = (end?: FlowEnd) =>
    plan(
      shaped(
        [
          { key: "a", label: "a" },
          { key: "b", label: "b" },
        ],
        [{ from: "a", to: "b", end }],
      ),
    ).arrows[0].head;

  it("keeps the triangle for an ordinary arrow", () => {
    expect(ends()).toBe(ends("arrow"));
    expect(ends()).toMatch(/^M [\d.]+ [\d.]+ L/);
  });

  it("draws a dot, a cross, or nothing for the other heads", () => {
    expect(ends("circle")).toContain(" A 4 4 ");
    // Two bars, each a closed path of its own.
    expect(ends("cross").match(/Z/g)).toHaveLength(2);
    expect(ends("none")).toBe("");
  });

  it("copies each head back out as the link it was read from", () => {
    const text = mermaid(
      shaped(
        [
          { key: "a", label: "a" },
          { key: "b", label: "b" },
        ],
        [
          { from: "a", to: "b", end: "circle" },
          { from: "a", to: "b", end: "cross", label: "fails" },
          { from: "a", to: "b", end: "none" },
        ],
      ),
    );
    expect(text).toContain("n0 --o n1");
    expect(text).toContain("n0 --x|fails| n1");
    expect(text).toContain("n0 --- n1");
  });
});
