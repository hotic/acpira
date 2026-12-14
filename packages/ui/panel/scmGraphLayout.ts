import type { ScmCommit } from '@acpira/shared/protocol';

// Number of distinct lane colors exposed as --graph-0 .. --graph-5 in tokens.css
export const GRAPH_PALETTE_SIZE = 6;
// Cap concurrent lanes so an extreme octopus history never crushes commit subjects in a narrow sidebar
export const GRAPH_MAX_LANES = 6;

export interface LaneSegment {
  lane: number;
  color: number;
}

export interface LaneCurve {
  from: number;
  to: number;
  color: number;
}

export interface CommitGraphRow {
  lane: number;
  color: number;
  merge: boolean;
  // Vertical segment entering the node from the row above on the same lane
  inStraight: boolean;
  // Curves from upper lanes merging into this node's lane
  mergeIn: LaneCurve[];
  // Continuous vertical segments on other lanes that cross this row untouched
  passThrough: LaneSegment[];
  // Edges leaving this node toward its parents in the lower half of the row
  outEdges: LaneCurve[];
  // Active lanes immediately below this row, drawn through expanded commit file rows
  afterLanes: LaneSegment[];
}

export interface GraphLayout {
  rows: CommitGraphRow[];
  lanes: number;
}

interface ActiveLane {
  hash: string;
  color: number;
}

function allocLane(active: (ActiveLane | null)[]): number {
  for (let i = 0; i < active.length; i++) {
    if (active[i] === null) return i;
  }
  return active.length;
}

function trimNullTail(active: (ActiveLane | null)[]): void {
  while (active.length > 0 && active[active.length - 1] === null) active.pop();
}

// Assign multi-lane columns and bezier connections to a topo-ordered commit list.
// Keeping each lane pointed at its target parent hash until that commit arrives guarantees every branch fork and merge
// connects directly between real parent/child nodes while keeping the main trunk anchored on the leftmost lane.
export function layoutCommitGraph(commits: readonly ScmCommit[]): GraphLayout {
  const active: (ActiveLane | null)[] = [];
  const rows: CommitGraphRow[] = [];
  let nextColor = 0;
  let maxLanes = 1;

  const takeColor = () => nextColor++ % GRAPH_PALETTE_SIZE;

  for (const commit of commits) {
    // Locate all lanes currently waiting for this commit
    const hits: number[] = [];
    for (let i = 0; i < active.length; i++) {
      if (active[i]?.hash === commit.hash) hits.push(i);
    }

    let lane: number;
    let color: number;
    let inStraight = false;
    const mergeIn: LaneCurve[] = [];

    if (hits.length > 0) {
      lane = hits[0]!;
      color = active[lane]!.color;
      inStraight = true;
      for (let h = 1; h < hits.length; h++) {
        const from = hits[h]!;
        mergeIn.push({ from, to: lane, color: active[from]!.color });
        active[from] = null;
      }
    } else {
      lane = allocLane(active);
      color = takeColor();
      active[lane] = { hash: commit.hash, color };
    }

    // Lanes unaffected by this commit continue vertically from top to bottom
    const passThrough: LaneSegment[] = [];
    for (let i = 0; i < active.length; i++) {
      const slot = active[i];
      if (i !== lane && slot != null) passThrough.push({ lane: i, color: slot.color });
    }

    const outEdges: LaneCurve[] = [];
    const parents = commit.parents;
    if (parents.length === 0) {
      active[lane] = null;
    } else {
      // First parent stays on the commit's own lane to preserve trunk continuity
      const firstParent = parents[0]!;
      active[lane] = { hash: firstParent, color };
      outEdges.push({ from: lane, to: lane, color });

      // Additional parents (merge commits) fork out onto side lanes
      for (let p = 1; p < parents.length; p++) {
        const parentHash = parents[p]!;
        const target = allocLane(active);
        const branchColor = takeColor();
        active[target] = { hash: parentHash, color: branchColor };
        outEdges.push({ from: lane, to: target, color: branchColor });
      }
    }

    trimNullTail(active);

    const afterLanes: LaneSegment[] = [];
    for (let i = 0; i < active.length; i++) {
      const slot = active[i];
      if (slot != null) afterLanes.push({ lane: i, color: slot.color });
    }

    let rowMax = lane + 1;
    for (const s of passThrough) if (s.lane + 1 > rowMax) rowMax = s.lane + 1;
    for (const c of mergeIn) if (Math.max(c.from, c.to) + 1 > rowMax) rowMax = Math.max(c.from, c.to) + 1;
    for (const c of outEdges) if (Math.max(c.from, c.to) + 1 > rowMax) rowMax = Math.max(c.from, c.to) + 1;
    if (rowMax > maxLanes) maxLanes = rowMax;

    rows.push({
      lane,
      color,
      merge: parents.length > 1,
      inStraight,
      mergeIn,
      passThrough,
      outEdges,
      afterLanes,
    });
  }

  return { rows, lanes: Math.min(maxLanes, GRAPH_MAX_LANES) };
}
