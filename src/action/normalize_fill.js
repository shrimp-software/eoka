function(value) {
    const probe = this.cloneNode(false);
    probe.value = value;
    if (this.type === 'range') {
        if (!Number.isFinite(Number(value)) || !probe.validity.valid || Number(probe.value) !== Number(value)) return null;
        value = probe.value;
        if (!tuckedIn(this)) return value;
        // React Aria tells the page of a finished change after a key or a drag
        // only, so such a slider goes to the value next to it, and a key takes
        // the last step. Up and Down mean the same in every direction.
        const step = by => {
            probe.value = value;
            try { probe[by](); } catch { return null; }
            return probe.value === value ? null : probe.value;
        };
        const below = step('stepDown');
        const near = below ?? step('stepUp');
        return near === null ? value : { value, near, key: below === null ? 'ArrowDown' : 'ArrowUp' };
    }
    // Chrome turns any other text into black.
    if (this.type === 'color' && !/^#[0-9a-f]{6}$/i.test(value)) return null;
    return value === '' || probe.value !== '' ? probe.value : null;
}
