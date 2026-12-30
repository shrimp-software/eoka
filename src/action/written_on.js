// Whether `hit` is a shape that paints nothing, laid over `target`, a label in a
// drawing, to take its presses, as in the legends of Plotly and in bpmn-js. Sure
// only of one in a <g> whose only text is the label, and not of the only <g> of
// the drawing, where the shape may lie over all of it.
const laidOver = (target, hit) => {
    const { fill, fillOpacity, stroke, strokeOpacity, opacity } = getComputedStyle(hit);
    const clear = (color, alpha) => color === 'none' || alpha === '0' || color === 'rgba(0, 0, 0, 0)';
    if (opacity !== '0' && !(clear(fill, fillOpacity) && clear(stroke, strokeOpacity))) return false;
    let both = target.parentElement;
    while (both && !(both.localName === 'g' && both.contains(hit))) both = both.parentElement;
    return !!both && both.textContent.trim() === target.textContent.trim()
        && (both.parentElement.localName !== 'svg' || Array.from(both.parentElement.children).filter(el => el.localName === 'g').length > 1);
};
// Whether `hit` is the shape that `target`, a label in a drawing, is written on.
// Such a label often lets the pointer through, so that its shape takes the press.
// Sure only of a shape painted before the label and held by the same nearest
// <g>, not counting a <g> around the label alone.
const writtenOn = (target, hit) => {
    if (!target.ownerSVGElement || !(hit instanceof SVGGeometryElement)) return false;
    if (laidOver(target, hit)) return true;
    if (getComputedStyle(target).pointerEvents !== 'none') return false;
    let label = target, group = target.parentElement;
    const alone = () => Array.from(group.children).every(el => el === label || /^(title|desc)$/.test(el.localName));
    while (group && (group.localName !== 'g' || alone())) {
        if (!/^(g|text|tspan|textPath)$/.test(group.localName)) return false;
        [label, group] = [group, group.parentElement];
    }
    if (!group || hit.parentElement !== group || !(hit.compareDocumentPosition(label) & Node.DOCUMENT_POSITION_FOLLOWING)) return false;
    // A group of several shapes and labels, or the only one of the drawing, may
    // be its canvas, and the shape a background.
    const parts = Array.from(group.children);
    const shapes = parts.filter(el => el instanceof SVGGeometryElement);
    const labels = parts.filter(el => /^(g|text)$/.test(el.localName) && el.textContent.trim()
        && !el.querySelector('rect,circle,ellipse,line,polyline,polygon,path'));
    if (shapes.length > 1 && labels.length > 1) return false;
    const around = group.parentElement;
    return around.localName !== 'svg' || Array.from(around.children).filter(el => el.localName === 'g').length > 1;
};
