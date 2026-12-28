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
    // A closed root's slots are only known to the root, so the closed ones that
    // hold the target are asked.
    const roots = [];
    for (let root = target.getRootNode(); root instanceof ShadowRoot && roots.length < 64; root = root.host.getRootNode()) roots.push(root);
    const slotOf = (node) => {
        const root = node.assignedSlot ? null : roots.find(r => r.host === node.parentNode);
        return node.assignedSlot || (root && Array.from(root.querySelectorAll('slot')).find(slot => slot.assignedNodes().includes(node)));
    };
    const up = (el) => slotOf(el) || el.parentElement || el.getRootNode().host;
    // Whether `hit` is the text (the value or placeholder) that a drop-down
    // widget draws over its own input, or the box around an input that takes no
    // pointer itself. The box they share must have no other control, and the
    // text must look like part of it: about as large as the input, with its
    // cursor and no background, border or place of its own. Anything else over
    // the input (a dialog, a banner, a header, a tag, an icon) is a cover.
    const drawnOver = (hit) => {
        if (target.localName !== 'input' || target.getAttribute('role') !== 'combobox') return false;
        let box = target.parentElement;
        while (box && !box.contains(hit)) box = box.parentElement;
        const others = box ? Array.from(box.querySelectorAll(otherControl + ',[tabindex],[onclick]')) : [null];
        if (others.some(el => el !== target && el?.type !== 'hidden')) return false;
        const own = target.getBoundingClientRect(), over = hit.getBoundingClientRect();
        const cursor = getComputedStyle(box).cursor;
        if (!['pointer', 'text'].includes(cursor) || over.height > 3 * own.height) return false;
        if (hit === box) return getComputedStyle(target).pointerEvents === 'none';
        if (over.width < own.width / 2 || over.width <= over.height || !/[\p{L}\p{N}]/u.test(hit.textContent)
            || hit.querySelector('svg,img,i') || !hit.checkVisibility({ opacityProperty: true })) return false;
        for (let el = hit; el !== box; el = el.parentElement) {
            const style = getComputedStyle(el);
            if (style.cursor !== cursor || style.backgroundColor !== 'rgba(0, 0, 0, 0)' || style.backgroundImage !== 'none'
                || parseFloat(style.borderTopWidth) || ['fixed', 'sticky'].includes(style.position)
                || el.matches('svg,img,i,[role],[aria-hidden="true"]')) return false;
        }
        return true;
    };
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
        return hit && drawnOver(hit) ? 'field' : null;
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
