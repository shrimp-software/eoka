// How the pointer gets from (px, py) to `target` at (tx, ty) without leaving the
// element whose hover shows the target, as a person steers through a menu: its
// submenu closes once the pointer is over the next item. Null if the usual way
// will do, else the points `via` which to go and how much `room`, in pixels,
// there is on both sides. `at` and `up` are those of `spot`.
function hoverRoute(target, { at, up }, [px, py], [tx, ty]) {
    const above = new Set();
    for (let el = target; el; el = up(el)) above.add(el);
    let owner = at(px, py).hit;
    while (owner && !above.has(owner)) owner = up(owner);
    if (!owner || owner === target || owner === document.body || owner === document.documentElement) return null;
    // Only a box that floats comes and goes with the hover of what it hangs on.
    let floats = false;
    for (let el = target; el !== owner && !floats; el = up(el)) floats = /^(absolute|fixed)$/.test(getComputedStyle(el).position);
    if (!floats) return null;
    // What fills the page is not a menu's item, and hard to leave.
    const { width, height } = owner.getBoundingClientRect();
    if (width * height > innerWidth * innerHeight / 2) return null;
    const inside = (x, y) => {
        let el = at(x, y).hit;
        while (el && el !== owner) el = up(el);
        return !!el;
    };
    // Whether the lines between `points`, and curves that stray from their
    // middle by `stray(dx, dy, length)`, stay inside.
    const clear = (points, stray) => points.slice(1).every(([bx, by], i) => {
        const [ax, ay] = points[i], dx = bx - ax, dy = by - ay, length = Math.hypot(dx, dy) || 1;
        const most = stray(dx, dy, length);
        for (let s = 0; s <= length; s += 4) {
            const off = most * Math.min(1, 7 * Math.min(s, length - s) / length);
            for (const o of [0, off, -off]) {
                if (!inside(ax + (dx * s - dy * o) / length, ay + (dy * s + dx * o) / length)) return false;
            }
        }
        return true;
    });
    const from = [px, py], to = [tx, ty], dx = tx - px, dy = ty - py, length = Math.hypot(dx, dy);
    if (length < 8) return null;
    // The usual way, `HumanSpeed::motion`: a wide curve, and past the target
    // and back if that is far.
    const past = length > 500 ? Math.min(40, Math.max(10, length / 20)) / length : 0;
    const usual = (dx, dy, length) => 0.75 * Math.min(length / 4, 50) * (Math.abs(dx) + Math.abs(dy)) / length + 0.2 * Math.abs(dx * dy) / length;
    if (clear([from, [tx + dx * past, ty + dy * past]], usual)) return null;
    for (const room of [24, 12, 6, 2]) {
        const near = (v) => v + (Math.random() - 0.5) * room;
        // Straight, or around a corner: along the item first, or along the box.
        for (const via of [[], [[near(tx), near(py)]], [[near(px), near(ty)]]]) {
            if (clear([from, ...via, to], (dx, dy, length) => 0.75 * Math.min(length / 4, room))) return { room, via };
        }
    }
    return null;
}
