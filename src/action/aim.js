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
    // Descend through shadow roots at the point, open ones and the closed
    // roots that hold this element, which it can reach from inside.
    const roots = [];
    for (let root = this.getRootNode(); root instanceof ShadowRoot && roots.length < 64; root = root.host.getRootNode()) roots.push(root);
    for (let depth = 0; hit && depth < 64; depth++) {
        const root = hit.shadowRoot || roots.find(r => r.host === hit);
        const inner = root?.elementFromPoint(x, y);
        if (!inner || inner === hit) break;
        hit = inner;
    }
    return hit === this || this.contains(hit) ? [dx, dy] : null;
}
