function(clicked) {
    // Whether typing to the focus reaches the grid cell that holds this
    // element: the cell, something inside it, or its grid has the focus. A
    // grid that keeps the focus names its selected cell. If it does not, the
    // one just `clicked` is taken to be it.
    const cell = this.closest('[role="gridcell"]');
    const focus = cell?.getRootNode().activeElement;
    if (!focus) return false;
    if (cell.contains(focus)) return true;
    const role = focus.getAttribute('role');
    if ((role !== 'grid' && role !== 'treegrid') || !focus.contains(cell)) return false;
    const named = focus.getAttribute('aria-activedescendant');
    return named ? named === cell.id : clicked;
}
