function(by, fx, fy) {
    // An offset from the point `spot` chose by fractions of its box's
    // half-size, in CSS pixels, kept only if the point there hits too.
    const { x, y, halfWidth, halfHeight, at } = spot(this, by, true);
    const dx = fx * Math.max(0, halfWidth - 2), dy = fy * Math.max(0, halfHeight - 2);
    return at(x + dx, y + dy).taker ? [dx, dy] : null;
}
