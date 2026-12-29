// Where a wheel notch at (x, y) does no harm: null if there, a point to move
// the pointer to first, or false if there is none. Chrome takes a notch on a
// number field that has the focus as a step of its value, also when the scroll
// brings the field under the pointer, and pages do so with controls of their
// own. The point is one whose notches scroll what they would scroll from the
// field, or the nearest scroller around it that also holds `target`, if given.
function wheelPlace(target, x, y, down) {
    // The roots around the target, to see into the closed ones.
    const roots = [];
    for (let root = target?.getRootNode(); root instanceof ShadowRoot; root = root.host.getRootNode()) roots.push(root);
    const rootOf = (el) => el?.shadowRoot || roots.find(root => root.host === el);
    const up = (el) => el.assignedSlot || el.parentElement || el.getRootNode().host || el.ownerDocument.defaultView?.frameElement;
    // How far the document that holds `el` is from the top one.
    const shift = (el) => {
        let left = 0, top = 0;
        for (let frame = el.ownerDocument.defaultView?.frameElement; frame; frame = frame.ownerDocument.defaultView?.frameElement) {
            const box = frame.getBoundingClientRect();
            left += box.left + frame.clientLeft;
            top += box.top + frame.clientTop;
        }
        return [left, top];
    };
    let field = document.activeElement;
    for (let inner = field; inner; inner = rootOf(field)?.activeElement || field.contentDocument?.activeElement) field = inner;
    if (!field) return null;
    // What a frame of another site or a closed root has inside is not known.
    const foreign = field.localName === 'iframe' || field.localName === 'frame';
    const closed = !rootOf(field) && field.matches(':focus') && !field.isContentEditable
        && (field.localName.includes('-') || (field.tabIndex < 0 && !field.hasAttribute('tabindex')));
    // Without a target, a notch over a frame is meant to scroll the frame.
    if (foreign ? !target : !closed && !field.matches('input[type="number"],input[type="range"],input[inputmode="decimal"],input[aria-roledescription],[role="spinbutton"],[role="slider"]')) return null;

    const scrolls = (el) => {
        const page = el.ownerDocument, style = getComputedStyle(el).overflowY;
        if (el === page.documentElement) {
            // The viewport takes its overflow from the root, or else from the body.
            const shown = style === 'visible' && page.body ? getComputedStyle(page.body).overflowY : style;
            if (shown === 'hidden' || shown === 'clip') return false;
            el = page.scrollingElement || el;
        } else if (!/auto|scroll/.test(style) || (el === page.body && getComputedStyle(page.documentElement).overflowY === 'visible')) {
            return false;
        }
        return down ? el.scrollHeight - el.clientHeight - el.scrollTop > 1 : el.scrollTop > 1;
    };
    const scroller = (el) => {
        while (el && !scrolls(el)) el = up(el);
        return el || null;
    };
    const holds = (outer, el) => {
        while (el && el !== outer) el = up(el);
        return !!el;
    };
    let wanted = scroller(field);
    while (target && wanted && !holds(wanted, target)) wanted = scroller(up(wanted));

    // The field with a margin, in the top document's coordinates, and whether
    // the scroll moves it.
    const box = field.getBoundingClientRect(), [dx, dy] = shift(field);
    const left = box.left + dx - 4, right = box.right + dx + 4, top = box.top + dy - 4, bottom = box.bottom + dy + 4;
    let moves = true;
    for (let el = field; el && el !== wanted; el = up(el)) moves &&= getComputedStyle(el).position !== 'fixed';
    // Going down, whatever moves comes up to the pointer from below it.
    const harms = (x, y) => x >= left && x <= right
        && (top <= y || (moves && down)) && (bottom >= y || (moves && !down));
    if (!harms(x, y)) return null;
    if (target && !wanted) return false;

    const hitAt = (x, y) => {
        let hit = document.elementFromPoint(x, y);
        while (hit) {
            const [dx, dy] = hit.contentDocument ? shift(hit.contentDocument.documentElement) : shift(hit);
            const inner = (hit.contentDocument || rootOf(hit))?.elementFromPoint(x - dx, y - dy);
            if (!inner || inner === hit) break;
            hit = inner;
        }
        return hit;
    };
    // Beside the field if possible, else at the nearest of some points all over.
    const away = () => 4 + Math.random() * 24;
    const places = [[right + away(), y], [left - away(), y], [x, bottom + away()], [x, top - away()]];
    const spread = [];
    for (let i = 0; i < 36; i++) spread.push([(i % 6 + Math.random()) / 6 * innerWidth, (Math.floor(i / 6) + Math.random()) / 6 * innerHeight]);
    const far = ([a, b]) => Math.hypot(a - x, b - y);
    places.push(...spread.sort((a, b) => far(a) - far(b)));
    const good = ([x, y]) => {
        if (x < 4 || y < 4 || x > innerWidth - 20 || y > innerHeight - 4 || harms(x, y)) return false;
        const hit = hitAt(x, y);
        // A frame of another site keeps the notch to itself.
        return !!hit && !/^i?frame$/.test(hit.localName) && scroller(hit) === wanted;
    };
    return places.find(good) || (closed && !target ? null : false);
}
