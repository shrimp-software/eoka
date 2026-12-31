function(n, anyway) {
    if (!this.isConnected && !anyway) return null;
    if (!(this instanceof HTMLInputElement) || this.type !== 'file' || (n > 1 && !this.multiple)) return false;
    globalThis.eokaUpload?.stop();
    const noted = { files: null };
    noted.arrived = new Promise(resolve => { noted.arrive = resolve; });
    const note = event => {
        if (!event.isTrusted || noted.files || (event.currentTarget !== this && event.composedPath()[0] !== this)) return;
        noted.files = Array.from(this.files, f => ({ name: f.name, size: f.size }));
        // The page put another input here meanwhile, and may not hear this one.
        if (!event.composedPath().includes(this.ownerDocument)) noted.files = { replaced: noted.files };
        noted.arrive(noted.files);
    };
    // The window hears it before the page's own handlers; it cannot tell
    // which input of a closed shadow root it was, so the input is asked too.
    const places = [this.ownerDocument.defaultView, this];
    for (const place of places) place.addEventListener('input', note, true);
    noted.stop = () => {
        for (const place of places) place.removeEventListener('input', note, true);
        noted.arrive(noted.files);
    };
    globalThis.eokaUpload = noted;
    return true;
}
