function(by, fx, fy, from, aimed) {
    // An offset from the point `spot` chose by fractions of its box's
    // half-size, in CSS pixels, closer to that point where the offset would
    // press something else: what is not the target, or a control inside it (the
    // button on a card) that the point itself is not on. With `from`, the
    // pointer's place as an offset from the same point, also the `route` there;
    // see `hoverRoute`. With `aimed`, an offset it gave before, whether that one
    // still will do: many a card shows its buttons once the pointer is on it.
    const found = spot(this, by, true);
    const { x, y, halfWidth, halfHeight, at, up } = found;
    // Many a page marks a control by its cursor alone.
    const pressable = `${otherControl},label,[tabindex],[onclick]`;
    const controlAt = ({ hit }) => {
        let el = hit;
        while (el && el !== this && !el.matches(pressable)) el = up(el);
        return [el, getComputedStyle(hit).cursor];
    };
    const [control, cursor] = found.hit ? controlAt(found) : [];
    // Input goes to whole pixels, so those around the point count too.
    const fits = ([dx, dy]) => [[0, 0], [-1, -1], [1, -1], [-1, 1], [1, 1]].every(([px, py]) => {
        const there = at(Math.round(x + dx) + px, Math.round(y + dy) + py);
        if (!there.taker) return false;
        const [inside, shown] = controlAt(there);
        return (inside === control && shown === cursor)
            || (!!aimed && inside === this && shown === getComputedStyle(this).cursor);
    });
    if (aimed) return fits(aimed);
    const full = [fx * Math.max(0, halfWidth - 2), fy * Math.max(0, halfHeight - 2)];
    const offset = [1, 0.5, 0.25].map(part => full.map(by => by * part)).find(fits) ?? [0, 0];
    const route = from && hoverRoute(this, found, [x + from[0], y + from[1]], [x + offset[0], y + offset[1]]);
    if (route) route.via = route.via.map(([vx, vy]) => [vx - x, vy - y]);
    return { offset, route };
}
