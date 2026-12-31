// The box of `el` in the viewport, and that of the part of its image that an
// <area> of an image map takes; see `drawnBy`.
function boxOf(el) {
    return el.localName === 'area' ? areaShape(el).box : drawnBy(el).getBoundingClientRect();
}
// That box, and the smaller boxes to look for a free spot in when its middle
// is not the area's: an odd shape, or another area before it in the map. Chrome
// reads coordinates as CSS pixels from the corner of the image, its border and
// padding included, whatever its file's size. An area ends where the image does.
function areaShape(area) {
    const image = drawnBy(area), none = { box: new DOMRect(), parts: () => [] };
    const { offsetWidth: width, offsetHeight: height } = image;
    if (image === area || !width || !height) return none;
    const outer = image.getBoundingClientRect(), sx = outer.width / width, sy = outer.height / height;
    const place = (left, top, right, bottom) =>
        new DOMRect(outer.left + left * sx, outer.top + top * sy, (right - left) * sx, (bottom - top) * sy);

    const coords = (area.getAttribute('coords') || '').split(/[\s,;]+/).filter(Boolean).map(parseFloat);
    const kind = area.shape.toLowerCase(), poly = kind.startsWith('poly');
    const xs = coords.filter((_, i) => i % 2 === 0), ys = coords.filter((_, i) => i % 2 === 1);
    let sides = [0, 0, width, height];
    if (kind.startsWith('circ')) {
        const [x, y, radius] = coords;
        sides = [x - radius, y - radius, x + radius, y + radius];
    } else if (kind !== 'default') {
        const corners = poly ? coords.length : 4;
        sides = coords.length < 4 ? [] : [Math.min, Math.max].flatMap(most =>
            [most(...xs.slice(0, corners / 2)), most(...ys.slice(0, corners / 2))]);
    }
    const [left, top] = [Math.max(0, sides[0]), Math.max(0, sides[1])];
    const [right, bottom] = [Math.min(width, sides[2]), Math.min(height, sides[3])];
    if (!(right > left && bottom > top)) return none;

    const parts = () => {
        const ROWS = 8, COLUMNS = 8, tall = (bottom - top) / ROWS;
        const spans = [];
        for (let row = 0; row < ROWS; row++) {
            const y = top + row * tall, middle = y + tall / 2;
            // Where the row's middle crosses the outline, in pairs.
            const cuts = !poly ? [left, right] : ys.flatMap((y1, i) => {
                const next = (i + 1) % ys.length, y2 = ys[next];
                return (y1 > middle) === (y2 > middle) ? [] : [xs[i] + (xs[next] - xs[i]) * (middle - y1) / (y2 - y1)];
            }).sort((a, b) => a - b);
            for (let i = 0; i + 1 < cuts.length; i += 2) {
                const [from, to] = [Math.max(left, cuts[i]), Math.min(right, cuts[i + 1])];
                if (to > from) spans.push([from, y, to, y + tall]);
            }
        }
        // The widest first, then pieces of each.
        spans.sort((a, b) => (b[2] - b[0]) - (a[2] - a[0]));
        const pieces = spans.slice(0, 64).flatMap(([from, y, to, end]) => Array.from({ length: COLUMNS },
            (_, i) => [from + (to - from) * i / COLUMNS, y, from + (to - from) * (i + 1) / COLUMNS, end]));
        return spans.concat(pieces).map(sides => place(...sides));
    };
    return { box: place(left, top, right, bottom), parts };
}
