function(d, x, y) {
  // Whether the moves of the mouse pressed at (x, y) may name its button. If
  // so, they stay mouse moves: until the button goes up, the drag and drop
  // Chrome would start on a link, an image or a selection is cancelled.
  let e;
  for (;;) {
    e = d.elementFromPoint(x, y);
    while (e && e.shadowRoot) {
      const inner = e.shadowRoot.elementFromPoint(x, y);
      if (!inner || inner === e) break;
      e = inner;
    }
    if (!e) return false;
    if (!e.matches('iframe,frame,object,embed,fencedframe')) break;
    // A document of another site cannot be reached.
    if (!e.contentDocument) return false;
    const box = e.getBoundingClientRect();
    x -= box.x + e.clientLeft;
    y -= box.y + e.clientTop;
    d = e.contentDocument;
  }
  // A press the page did not cancel put the caret there, with no text in
  // between, and then the moves select what they pass and scroll at an edge.
  // That is wanted from text and controls, and comes with a capture; any
  // other drag goes without.
  const { anchorNode, anchorOffset, isCollapsed } = d.getSelection();
  const at = d.caretPositionFromPoint(x, y);
  const text = (from, to) => {
    const range = d.createRange();
    range.setStart(...from);
    range.setEnd(...to);
    return range.toString().trim();
  };
  const caret = [anchorNode, anchorOffset];
  const point = at && [at.offsetNode, at.offset];
  // The range is empty in the wrong order.
  if (anchorNode && isCollapsed && !(at && (text(caret, point) || text(point, caret)))) {
    let wanted = e.matches('input,textarea,select') || e.isContentEditable ||
      (at && at.offsetNode.nodeType === 3 && at.offsetNode.parentNode === e &&
        /^(auto|text|vertical-text)$/.test(getComputedStyle(e).cursor));
    // The mouse is always pointer 1.
    for (let n = e; n && !wanted; n = n.assignedSlot || n.parentElement || n.getRootNode().host) {
      wanted = n.hasPointerCapture(1);
    }
    if (!wanted) return false;
  }
  const w = d.defaultView;
  const released = new w.AbortController();
  const options = { capture: true, signal: released.signal };
  w.addEventListener('dragstart', event => {
    event.preventDefault();
    event.stopImmediatePropagation();
  }, options);
  for (const type of ['mouseup', 'mousedown']) {
    w.addEventListener(type, () => released.abort(), options);
  }
  return true;
}
