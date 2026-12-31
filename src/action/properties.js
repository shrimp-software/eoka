function(by) {
    const rect = boxOf(this), shown = drawnBy(this);
    const style = getComputedStyle(shown);
    const boxed = this.isConnected && rect.width > 0 && rect.height > 0 && style.visibility !== 'hidden' && style.visibility !== 'collapse';
    // Content in a closed <details> or under content-visibility:hidden keeps
    // its box but is not drawn. content-visibility:auto counts as drawn: it is
    // as soon as it is scrolled to.
    const visible = boxed && shown.checkVisibility();
    const disabled = this.matches(':disabled') || !!this.closest('[aria-disabled="true"],[inert]')
        || (by === 'part' && !!this.closest('label')?.control?.matches(':disabled,[aria-disabled="true"]'));
    const input = this instanceof HTMLInputElement;
    const textInput = input && ['text','search','url','tel','email','password','number'].includes(this.type);
    const nativeInput = input && ['range','date','time','datetime-local','month','week','color'].includes(this.type);
    const fillMode = this.isContentEditable || this instanceof HTMLTextAreaElement || textInput ? 'text' : nativeInput ? 'native' : null;
    const editable = !disabled && !this.readOnly && this.getAttribute('aria-readonly') !== 'true' && fillMode !== null;
    // One that says it takes no text is not waited for as a cell.
    const cell = fillMode === null && !!this.closest('[role="gridcell"]')
        && this.closest('[aria-readonly]')?.getAttribute('aria-readonly') !== 'true';
    const {x,y,hit,taker} = spot(this, by, boxed);
    const receives = taker !== null;
    // What takes the pointer instead (a consent banner, a modal), so a
    // timeout can name what to dismiss.
    const name = (el) => {
        let text = el.localName + (el.id ? '#' + el.id : '');
        for (const c of Array.from(el.classList).slice(0, 2)) text += '.' + c;
        const label = el.getAttribute('aria-label') || el.getAttribute('role');
        return label ? text + '[' + label.slice(0, 40) + ']' : text;
    };
    let coveredBy = null;
    if (boxed && !receives && hit) {
        coveredBy = name(hit);
        const owner = hit.parentElement && hit.parentElement.closest('[id]');
        if (owner && owner !== hit && owner !== document.body && owner !== document.documentElement) coveredBy += ' in ' + name(owner);
    }
    // Many a page keeps password managers off with a field that is read-only
    // until it gets the focus.
    const opens = !editable && !disabled && fillMode === 'text' && this.readOnly && this.getAttribute('aria-readonly') !== 'true';
    return {connected:this.isConnected,boxed,visible,disabled,editable,opens,editor:this.isContentEditable,input,fillMode,cell,receives,byLabel:taker === 'label',coveredBy,x,y,
        rect:[rect.left,rect.top,rect.width,rect.height],value:this.isContentEditable ? this.textContent : this.value,
        text:(this.innerText || this.textContent || '').normalize('NFC'),checked:typeof this.checked === 'boolean' ? this.checked : this.getAttribute('aria-checked') === 'true',
        selected:this.selectedOptions ? Array.from(this.selectedOptions,o=>o.value) : [],
        files:this.files ? Array.from(this.files,f=>({name:f.name,size:f.size})) : [],
        focused:focused(this),hovered:this.matches(':hover'),type:this.type || '',placeholder:this.placeholder || '',
        telephone:this.type === 'tel' || /(^|\s)tel/i.test(this.getAttribute('autocomplete') || ''),
        secret:this.type === 'password' || /password/i.test(this.getAttribute('autocomplete') || ''),
        inViewport:rect.bottom>0 && rect.right>0 && rect.top<innerHeight && rect.left<innerWidth};
}
