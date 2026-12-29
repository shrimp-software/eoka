function(by, fx, fy, from) {
    // An offset from the point `spot` chose by fractions of its box's
    // half-size, in CSS pixels, kept only if the point there hits too. With
    // `from`, the pointer's place as an offset from the same point, also the
    // `route` there; see `hoverRoute`.
    const found = spot(this, by, true);
    const { x, y, halfWidth, halfHeight, at } = found;
    let offset = [fx * Math.max(0, halfWidth - 2), fy * Math.max(0, halfHeight - 2)];
    if (!at(x + offset[0], y + offset[1]).taker) offset = [0, 0];
    const route = from && hoverRoute(this, found, [x + from[0], y + from[1]], [x + offset[0], y + offset[1]]);
    if (route) route.via = route.via.map(([vx, vy]) => [vx - x, vy - y]);
    return { offset, route };
}
