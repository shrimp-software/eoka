function(fx, fy) {
    // An offset from the visible box's centre by fractions of its half-size,
    // in CSS pixels, kept only if the point hits this element (as
    // properties.js checks the centre).
    const r = this.getBoundingClientRect();
    const left = Math.max(0, r.left), right = Math.min(innerWidth, r.right);
    const top = Math.max(0, r.top), bottom = Math.min(innerHeight, r.bottom);
    const dx = fx * Math.max(0, (right - left) / 2 - 2);
    const dy = fy * Math.max(0, (bottom - top) / 2 - 2);
    const x = (left + right) / 2 + dx, y = (top + bottom) / 2 + dy;
    let hit = this.ownerDocument.elementFromPoint(x, y);
    for (let depth = 0; hit?.shadowRoot && depth < 64; depth++) {
        const inner = hit.shadowRoot.elementFromPoint(x, y);
        if (inner === hit) break;
        hit = inner;
    }
    return hit === this || this.contains(hit) ? [dx, dy] : null;
}
