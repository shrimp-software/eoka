// Shared by properties.js, aim.js and stand_in.js; see `Node::script`.
const otherControl = 'a,button,input,select,textarea,summary,iframe,audio,video,[contenteditable],[role="button"],[role="link"]';
function spot(target, by, visible) {
    // Where to press `target`: the middle of its visible box, or of a smaller
    // box if that misses (a link that wraps has one per line, and the middle of
    // them all can lie between lines). `by` says what counts as a hit:
    // 'target' the target itself; 'label' its own <label> too, which works it
    // for the user; 'part' the target, a piece of such a label, but not a link
    // or another control in it.
    // The composed parent, so that a press inside a shadow root is on its host.
    const up = (el) => el.assignedSlot || el.parentElement || el.getRootNode().host;
    const takes = (hit) => {
        for (let el = hit; el; el = up(el)) {
            if (el === target) return 'target';
            if (by === 'part' && el.matches(otherControl)) return null;
        }
        // Pressing the label of a drop-down or slider only focuses it.
        if (by !== 'label' || target.localName === 'select' || target.type === 'range') return null;
        for (let el = hit; el; el = up(el)) {
            if (el.localName === 'label') return el.control === target ? 'label' : null;
            if (el.matches(otherControl)) return null;
        }
        return null;
    };
    const roots = [];
    for (let root = target.getRootNode(); root instanceof ShadowRoot && roots.length < 64; root = root.host.getRootNode()) roots.push(root);
    const at = (x, y) => {
        let hit = target.ownerDocument.elementFromPoint(x, y);
        // Descend through shadow roots at the point, open ones and the closed
        // roots that hold the target, which it can reach from inside.
        for (let depth = 0; hit && depth < 64; depth++) {
            const inner = (hit.shadowRoot || roots.find(r => r.host === hit))?.elementFromPoint(x, y);
            if (!inner || inner === hit) break;
            hit = inner;
        }
        const inView = x >= 0 && y >= 0 && x < innerWidth && y < innerHeight;
        return { hit, taker: visible && inView ? takes(hit) : null };
    };
    const probe = (box) => {
        const left = Math.max(0, box.left), right = Math.min(innerWidth, box.right);
        const top = Math.max(0, box.top), bottom = Math.min(innerHeight, box.bottom);
        const x = (left + right) / 2, y = (top + bottom) / 2;
        return { x, y, halfWidth: (right - left) / 2, halfHeight: (bottom - top) / 2, at, ...at(x, y) };
    };
    const middle = probe(target.getBoundingClientRect());
    if (middle.taker || !visible) return middle;
    let boxes = Array.from(target.getClientRects());
    if (by === 'part') {
        const range = target.ownerDocument.createRange();
        const walker = target.ownerDocument.createTreeWalker(target, NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_TEXT);
        while (boxes.length < 64 && walker.nextNode()) {
            range.selectNodeContents(walker.currentNode);
            boxes.push(...(walker.currentNode.nodeType === Node.TEXT_NODE ? range : walker.currentNode).getClientRects());
        }
        boxes = boxes.filter(box => box.width >= 4 && box.height >= 4);
    } else if (boxes.length < 2) {
        return middle;
    }
    for (const box of boxes.slice(0, 64)) {
        const found = probe(box);
        if (found.taker) return found;
    }
    return middle;
}
