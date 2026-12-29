(typed) => {
    // What typing to the focus would reach: 'text' for a field that takes it,
    // or 'cell' for a spreadsheet's selected cell, whose grid opens an editor
    // on the first key; 'readonly' for a cell that says it takes none.
    // Otherwise null. With `typed`, asked after a key went to the cell that the
    // last call found: 'taken' if the cell's text changed or something other
    // than a cell has the focus now, so that the key did something.
    if (document.designMode === 'on') return 'text';
    let active = document.activeElement;
    while (active?.shadowRoot?.activeElement) active = active.shadowRoot.activeElement;
    if (!active) return null;
    if (active.isContentEditable || active.editContext || active.localName === 'iframe' || active.localName === 'frame') return 'text';
    const field = active.localName === 'textarea' || (active.localName === 'input'
        && !['button', 'checkbox', 'color', 'file', 'hidden', 'image', 'radio', 'range', 'reset', 'submit'].includes(active.type));
    if (field && !active.disabled && !active.readOnly) return 'text';
    const role = active.getAttribute('role');
    if (role !== 'gridcell' && role !== 'grid' && role !== 'treegrid') {
        return typed && active !== document.body ? 'taken' : null;
    }
    // A grid that keeps the focus itself names its selected cell.
    const cell = (role !== 'gridcell' && active.getRootNode().getElementById?.(active.getAttribute('aria-activedescendant'))) || active;
    if (typed) {
        const before = globalThis.__eoka_cell;
        return before && (!before.cell.isConnected || (before.cell === cell && before.text !== cell.textContent)) ? 'taken' : null;
    }
    globalThis.__eoka_cell = { cell, text: cell.textContent };
    // A cell without the attribute has that of its grid.
    return cell.closest('[aria-readonly]')?.getAttribute('aria-readonly') === 'true' || cell.closest('[aria-disabled="true"]') ? 'readonly' : 'cell';
}
