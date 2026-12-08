// Insertion slot in a list or tab strip, using the span of each remaining item along the drag axis.
// The thresholds are midpoints between possible dragged centres, independent of the current slot,
// so swapping items never moves a threshold back under the pointer.
export function dropSlot(otherSizes: readonly number[], draggedSize: number, draggedCenter: number): number {
  let slot = 0;
  let offset = 0;
  for (const size of otherSizes) {
    if (draggedCenter > offset + (size + draggedSize) / 2) {
      offset += size;
      slot++;
    } else break;
  }
  return slot;
}
