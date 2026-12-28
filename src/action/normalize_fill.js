function(value) {
    const probe = this.cloneNode(false);
    probe.value = value;
    if (this.type === 'range') {
        return Number.isFinite(Number(value)) && probe.validity.valid && Number(probe.value) === Number(value) ? probe.value : null;
    }
    // Chrome turns any other text into black.
    if (this.type === 'color' && !/^#[0-9a-f]{6}$/i.test(value)) return null;
    return value === '' || probe.value !== '' ? probe.value : null;
}
