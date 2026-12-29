function(select) {
    // Focuses the target, with `select` selecting all of its content too, so
    // that typing replaces it. True once the focus is on it or, for a host that
    // delegates focus, inside it; false if it is not. Null if the document
    // named it before the call and lacks the focus itself: then nothing here
    // tells whether the focus came.
    const named = () => active(this) || !!(this.shadowRoot && this.shadowRoot.activeElement);
    const before = named();
    this.focus();
    const took = this.isConnected && named();
    if (select && this.isContentEditable) {
        const range = this.ownerDocument.createRange();
        range.selectNodeContents(this);
        const selection = this.ownerDocument.getSelection();
        selection.removeAllRanges();
        selection.addRange(range);
    } else if (select) {
        this.select();
    }
    return took && before && !this.ownerDocument.hasFocus() ? null : took;
}
