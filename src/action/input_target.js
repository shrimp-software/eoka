function() {
    // The connected/focused/editable fields of properties.js, without its
    // layout reads: checked before every sequentially typed character.
    const disabled = this.matches(':disabled') || !!this.closest('[aria-disabled="true"],[inert]');
    const input = this instanceof HTMLInputElement;
    const textInput = input && ['text','search','url','tel','email','password','number'].includes(this.type);
    const nativeInput = input && ['range','date','time','datetime-local','month','week'].includes(this.type);
    const fillMode = this.isContentEditable || this instanceof HTMLTextAreaElement || textInput ? 'text' : nativeInput ? 'native' : null;
    const editable = !disabled && !this.readOnly && this.getAttribute('aria-readonly') !== 'true' && fillMode !== null;
    let active = this.ownerDocument.activeElement;
    while(active?.shadowRoot?.activeElement) active = active.shadowRoot.activeElement;
    return this.isConnected && active === this && editable;
}
