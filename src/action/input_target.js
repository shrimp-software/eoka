function() {
    // The connected/focused/editable fields of properties.js, without its
    // layout reads: checked before every sequentially typed character.
    const disabled = this.matches(':disabled') || !!this.closest('[aria-disabled="true"],[inert]');
    const input = this instanceof HTMLInputElement;
    const textInput = input && ['text','search','url','tel','email','password','number'].includes(this.type);
    const nativeInput = input && ['range','date','time','datetime-local','month','week','color'].includes(this.type);
    const fillMode = this.isContentEditable || this instanceof HTMLTextAreaElement || textInput ? 'text' : nativeInput ? 'native' : null;
    const editable = !disabled && !this.readOnly && this.getAttribute('aria-readonly') !== 'true' && fillMode !== null;
    // Focus is retargeted at each shadow host, so each root up the chain must
    // name the node below it. Unlike host.shadowRoot, this sees closed roots.
    let focused = this.isConnected;
    for(let node = this, root = this.getRootNode(); focused; node = root.host, root = node.getRootNode()) {
        focused = root.activeElement === node;
        if(!(root instanceof ShadowRoot)) break;
    }
    return focused && editable;
}
