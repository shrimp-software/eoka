// The boxes of a code that takes one character in each: `from`, at least
// `after` more behind it, and whatever else is next to them. Null unless there
// are four or more, all alike, with no other kind of input among them (days,
// months and years are three).
const boxRow = (from, after) => {
    const small = box => box.maxLength === 1 || (box.maxLength < 0 && box.offsetWidth <= 80);
    const secret = box => /password/i.test(box.getAttribute('autocomplete') || '');
    const alike = box => box.type === from.type && small(box) && !secret(box)
        && Math.abs(box.offsetWidth - from.offsetWidth) <= 4 && Math.abs(box.offsetHeight - from.offsetHeight) <= 4;
    if (from.localName !== 'input' || !['text', 'tel', 'number'].includes(from.type) || !alike(from)) return null;
    for (let around = from.parentElement; around; around = around.parentElement) {
        const row = Array.from(around.querySelectorAll('input')).filter(box => box.offsetWidth > 1 && box.offsetHeight > 1);
        if (!row.every(alike)) return null;
        if (row.length >= 4 && row.indexOf(from) + after < row.length) return row;
    }
    return null;
};
