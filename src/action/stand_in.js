function() {
    // The visible piece of its label to press for a checkbox or radio button
    // that the page hides and draws itself, or null: this one can be seen, or
    // no label can. An invisible one that has a size may lie on top of its
    // drawing and take the press itself, which shows once it is in view. For a
    // slider, the thumb that its input is tucked away in.
    if (this.type === 'range') return tuckedIn(this);
    const shown = { visibilityProperty: true, opacityProperty: true };
    const box = this.getBoundingClientRect();
    const inView = box.right > 0 && box.bottom > 0 && box.left < innerWidth && box.top < innerHeight;
    const gone = !this.checkVisibility({ visibilityProperty: true }) || box.width <= 1 || box.height <= 1
        || getComputedStyle(this).clip !== 'auto'
        || box.right + scrollX <= 0 || box.bottom + scrollY <= 0;
    if (!gone && (!inView || this.checkVisibility(shown))) return null;
    let fallback = null;
    for (const label of this.labels || []) {
        for (const el of [label, ...Array.from(label.querySelectorAll('*')).slice(0, 63)]) {
            const { width, height } = el.getBoundingClientRect();
            if (el === this || width < 4 || height < 4 || !el.checkVisibility(shown)) continue;
            const control = el.closest(otherControl);
            if (control && control !== label && label.contains(control)) continue;
            if (spot(el, 'part', true).taker) return el;
            fallback ||= el;
        }
    }
    return fallback;
}
