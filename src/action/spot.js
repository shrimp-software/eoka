// The box of a number field without the arrows at its end, which change the
// number when pressed, and the box around its middle that keeps clear of them,
// if there is one, for when something covers the start. Any other box is itself.
function withoutArrows(target, box) {
    if (target.localName !== 'input' || target.type !== 'number') return [box];
    const style = getComputedStyle(target), rtl = style.direction === 'rtl';
    const flat = style.writingMode === 'horizontal-tb';
    const { left, right, top, bottom } = box;
    const size = flat ? box.width : box.height, css = (flat ? target.offsetWidth : target.offsetHeight) || size;
    // Chrome makes the arrows 15 pixels wide and tells no script where, or
    // whether, it draws them. A tiny field still has its first pixels, and one
    // that the page has taken out has no style.
    const taken = 18 + (parseFloat(style.paddingInlineEnd) || 0) + (parseFloat(style.borderInlineEndWidth) || 0);
    const free = Math.max(Math.min(4, css), css - taken) * size / (css || 1);
    const part = (from, to) => {
        // Where the text runs to the left or upwards, it starts at the far edge.
        const back = style.writingMode === 'sideways-lr' ? !rtl : rtl;
        const [a, b] = back ? [size - to, size - from] : [from, to];
        return flat ? { left: left + a, right: left + b, top, bottom } : { left, right, top: top + a, bottom: top + b };
    };
    return [part(0, free), free > size / 2 + 2 && part(size - free, free)];
}
function spot(target, by, visible) {
    // Where to press `target`: the middle of its visible box, or of a smaller
    // box if that misses (a link that wraps has one per line, and the middle of
    // them all can lie between lines). `by` says what counts as a hit:
    // 'target' the target itself; 'label' its own <label> too, which works it
    // for the user; 'part' the target, a piece of such a label, but not a link
    // or another control in it.
    // The composed parent, so that a press inside a shadow root is on its host.
    // A closed root's slots are only known to the root, so the closed ones that
    // hold the target are asked.
    const roots = [];
    for (let root = target.getRootNode(); root instanceof ShadowRoot && roots.length < 64; root = root.host.getRootNode()) roots.push(root);
    const slotOf = (node) => {
        const root = node.assignedSlot ? null : roots.find(r => r.host === node.parentNode);
        return node.assignedSlot || (root && Array.from(root.querySelectorAll('slot')).find(slot => slot.assignedNodes().includes(node)));
    };
    // A link that the page took out is its own root, and its `host` is a string.
    const shadowHost = (el) => el.getRootNode() instanceof ShadowRoot ? el.getRootNode().host : null;
    const up = (el) => slotOf(el) || el.parentElement || shadowHost(el);
    const takes = (hit) => {
        for (let el = hit; el; el = up(el)) {
            if (el === target) return 'target';
            if (by === 'part' && el.matches(otherControl)) return null;
        }
        if (writtenOn(target, hit)) return 'target';
        // Pressing the label of a drop-down or slider only focuses it.
        if (by !== 'label' || target.localName === 'select' || target.type === 'range') return null;
        for (let el = hit; el; el = up(el)) {
            if (el.localName === 'label') return el.control === target ? 'label' : null;
            if (el.matches(otherControl)) return null;
        }
        return null;
    };
    // A point on the host's own text hits the host; the <slot> that shows the
    // text says where in the shadow root it is.
    const slotAt = (root, x, y) => {
        const range = document.createRange();
        const text = Array.from(root.host.childNodes).find(node => {
            if (node.nodeType !== Node.TEXT_NODE) return false;
            range.selectNode(node);
            return Array.from(range.getClientRects()).some(r => x >= r.left && x < r.right && y >= r.top && y < r.bottom);
        });
        return text && slotOf(text);
    };
    const at = (x, y) => {
        let hit = target.ownerDocument.elementFromPoint(x, y);
        // Descend through shadow roots at the point, open ones and the closed
        // roots that hold the target, which it can reach from inside.
        for (let depth = 0; hit && depth < 64; depth++) {
            const root = hit.shadowRoot || roots.find(r => r.host === hit);
            const inner = root?.elementFromPoint(x, y);
            const next = inner && inner !== hit ? inner : root && slotAt(root, x, y);
            if (!next) break;
            hit = next;
        }
        const inView = x >= 0 && y >= 0 && x < innerWidth && y < innerHeight;
        return { hit, taker: visible && inView ? takes(hit) : null };
    };
    // The control inside the target that a point is on, or the target itself, and
    // the cursor there: many a page marks a control by that alone.
    const controlAt = ({ hit }) => {
        let el = hit;
        while (el && el !== target && !el.matches(`${otherControl},label,[tabindex],[onclick]`)) el = up(el);
        return [el, getComputedStyle(hit).cursor];
    };
    const probe = (box) => {
        const left = Math.max(0, box.left), right = Math.min(innerWidth, box.right);
        const top = Math.max(0, box.top), bottom = Math.min(innerHeight, box.bottom);
        const x = (left + right) / 2, y = (top + bottom) / 2;
        return { x, y, halfWidth: (right - left) / 2, halfHeight: (bottom - top) / 2, at, up, controlAt, ...at(x, y) };
    };
    const [clear, centred] = withoutArrows(target, boxOf(target));
    // Input goes to whole pixels, which an iframe may shift by a part of one, so
    // the target has to take those around the point too. Between two lines of a
    // link there may be less than a pixel.
    const sure = ({ x, y, taker }, room = 0.5) => taker && at(Math.round(x), Math.round(y)).taker
        && [[-room, -room], [room, -room], [-room, room], [room, room]].every(([dx, dy]) => at(x + dx, y + dy).taker);
    // The first box with such a middle, else the first whose very middle will do.
    const pick = (boxes) => {
        let found = middle;
        for (const box of boxes) {
            const next = probe(box);
            if (sure(next)) return next;
            if (!found.taker) found = next;
        }
        return found.taker ? found : middle;
    };
    let middle = probe(clear);
    if (!middle.taker && centred && visible) middle = probe(centred);
    if (middle.taker && globalThis.__eoka_sought?.el.deref() === target) delete globalThis.__eoka_sought;
    if (!visible || sure(middle)) return middle;
    if (target.localName === 'area') return pick(areaShape(target).parts());
    let boxes = Array.from(target.getClientRects());
    // The lines of a label in a drawing are parts of one box, too.
    if (by === 'part' || target instanceof SVGTextElement) {
        const range = target.ownerDocument.createRange();
        const walker = target.ownerDocument.createTreeWalker(target, NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_TEXT);
        while (boxes.length < 64 && walker.nextNode()) {
            range.selectNodeContents(walker.currentNode);
            boxes.push(...(walker.currentNode.nodeType === Node.TEXT_NODE ? range : walker.currentNode).getClientRects());
        }
        boxes = boxes.filter(box => box.width >= 4 && box.height >= 4);
    } else if (boxes.length < 2) {
        boxes = [];
    }
    const found = pick(boxes.slice(0, 64));
    const sought = globalThis.__eoka_sought;
    if (sure(found) || (!found.taker && (sought?.el.deref() !== target || performance.now() - sought.since < 500))) return found;
    // The middle is on the very edge of the target, or it is covered or cut off
    // after scrolling too: a region of a map or a slice of a ring, a pin half
    // behind another, a row wider than its list. After half a second, in which
    // what is on its way in or out has gone, any other place on it will do, the
    // nearest first, but not one on another control inside it.
    const ROWS = 9, { x, y, halfWidth, halfHeight } = middle;
    const width = 2 * halfWidth / ROWS, height = 2 * halfHeight / ROWS;
    const steps = Array.from({ length: ROWS }, (_, i) => i - (ROWS - 1) / 2);
    const cells = steps.flatMap(row => steps.map(column => [column * width, row * height]))
        .sort((a, b) => Math.hypot(...a) - Math.hypot(...b));
    const places = cells.map(([dx, dy]) => probe(new DOMRect(x + dx - width / 2, y + dy - height / 2, width, height)))
        .filter(place => {
            if (place.taker !== 'target') return false;
            const [control, cursor] = controlAt(place);
            return control === target && (target instanceof SVGElement || cursor === getComputedStyle(target).cursor);
        });
    // Rather not at an edge: many a target moves a little under the pointer.
    return places.find(place => sure(place, 4)) || places.find(place => sure(place)) || found;
}
