((box, target, typed, followed) => {
    // Whether `box`, which should hold just `typed`, still takes the next
    // character (true), can take no more and may soon hand the focus on
    // (`'full'`), or has handed it to the next empty box of its row (that
    // element). Null: nothing may be typed. Whether the frame itself has the
    // focus (null from `target`) is asked apart.
    const ready = target.call(box) !== false;
    const stay = ready && !followed ? true : null;
    if (box.value?.toLowerCase() !== typed.toLowerCase() || [...typed].length !== 1) return stay;
    const row = boxRow(box, 1);
    const next = row?.[row.indexOf(box) + 1];
    if (!next || next.value !== '') return stay;
    if (ready) return followed || box.maxLength === 1 ? 'full' : true;
    return target.call(next) !== false ? next : null;
})
