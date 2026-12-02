function(fx, fy) {
    // A point inside the visible box, offset from its centre by fractions of
    // its half-size, kept only if it hits this element (as properties.js
    // checks the centre).
    const r = this.getBoundingClientRect();
    const left = Math.max(0, r.left), right = Math.min(innerWidth, r.right);
    const top = Math.max(0, r.top), bottom = Math.min(innerHeight, r.bottom);
    const x = (left + right) / 2 + fx * Math.max(0, (right - left) / 2 - 2);
    const y = (top + bottom) / 2 + fy * Math.max(0, (bottom - top) / 2 - 2);
    let hit = this.ownerDocument.elementFromPoint(x, y);
    for (let depth = 0; hit?.shadowRoot && depth < 64; depth++) {
        const inner = hit.shadowRoot.elementFromPoint(x, y);
        if (inner === hit) break;
        hit = inner;
    }
    return hit === this || this.contains(hit) ? [x, y] : null;
}
