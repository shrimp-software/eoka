// The text matcher written the plain way: read every candidate, then keep the
// innermost matches. `text_candidates.js` must return the same elements, both
// among controls and usual text elements and, where those hold none, among all
// others.
function(text, mode) {
    const squash = s => s.replace(/[\u00AD\u061C\u200B\u200E\u200F\u202A-\u202E\u2060\u2066-\u2069\uFEFF]/g, '').normalize('NFC').replace(/\s+/g, ' ').trim();
    const needle = mode === 'exact' ? squash(text) : squash(text).toLowerCase();
    const holdsNeedle = text => mode === 'exact' ? text === needle : text.toLowerCase().includes(needle);
    // Choices that are not drawn show nothing, but for the chosen one of a
    // drop-down that is drawn itself. What only their absence makes match is none.
    const shown = (el, read, fits) => {
        const all = read(el);
        if (!fits(all)) return all;
        const gone = Array.from(el.querySelectorAll('option')).filter(option => !option.checkVisibility({ visibilityProperty: true })
            && !(option.selected && option.closest('select')?.checkVisibility({ visibilityProperty: true })));
        if (!gone.length) return all;
        const texts = gone.map(option => option.textContent);
        gone.forEach(option => { option.textContent = ''; });
        const left = read(el);
        gone.forEach((option, i) => { option.textContent = texts[i]; });
        return left;
    };
    // An element that draws no text is matched by all it holds, hidden or not, only
    // if that names it: it is something to press, or a drawing in it has that title.
    // (This reference used to match any such element, so that a spinner's box
    // stood for the content hidden in it.)
    const named = el => isControl(el) || el.localName === 'label' || getComputedStyle(el).cursor === 'pointer'
        || Array.from(el.querySelectorAll('title')).some(title => title.ownerSVGElement
            && title.parentElement.checkVisibility({ visibilityProperty: true }) && holdsNeedle(squash(title.textContent)));
    const matches = el => holdsNeedle(textOf(el))
        && (!!el.innerText || !el.textContent || named(el) || holdsNeedle(squash(drawn(el))));
    const CONTROL = 'a,button,input[type="submit"],input[type="button"],[role="button"],[onclick]';
    const isControl = el => el.matches(CONTROL) && el.localName !== 'body' && el.localName !== 'html';
    const STATIC = 'label,span,div,p,h1,h2,h3,h4,h5,h6,li,td,th,dt,dd,legend,summary,caption,figcaption,b,strong,em,i,small,mark,code';
    const parentOf = el => el.parentElement || el.getRootNode().host || null;
    // A control or label with slots, in a component that is no candidate
    // itself, is read as drawn, and does not hold what matches in its slots.
    const hostsOf = el => el.getRootNode().host ? [el.getRootNode().host, ...hostsOf(el.getRootNode().host)] : [];
    const component = el => slotted(el) && (isControl(el) || el.localName === 'label')
        && !hostsOf(el).some(host => host.matches(CONTROL + ',' + STATIC));
    const textOf = el => component(el) ? squash(drawn(el))
        // The `value` of a <button> is not shown for want of drawn choices in it.
        : shown(el, el => squash(el.innerText || el.textContent), holdsNeedle) || (el.innerText || el.textContent ? '' : squash(String(el.value || '')));
    const found = deepAll(CONTROL + ',' + STATIC + ',option').filter(el => isControl(el) || el.matches(STATIC) || el.closest('select'))
        .filter(el => matches(el) && el.checkVisibility({ visibilityProperty: true }));
    const holders = new Set();
    for (const el of found) {
        for (let up = parentOf(el); up; up = parentOf(up)) holders.add(up);
    }
    const inSlot = el => component(el) && Array.from(el.querySelectorAll('slot')).flatMap(slot => slot.assignedNodes({ flatten: true }))
        .some(node => found.some(other => node === other || holds(node, other)));
    const holds = (node, other) => {
        for (let up = parentOf(other); up; up = parentOf(up)) if (up === node) return true;
        return false;
    };
    const targets = new Set();
    for (const el of found.filter(el => !holders.has(el) && !inSlot(el))) {
        let control = el;
        while (control && !isControl(control)) control = parentOf(control);
        targets.add(control && textOf(control) === textOf(el) ? control : el);
    }
    const controls = Array.from(targets).filter(isControl);

    // Custom elements, <article> and <section> are no usual text elements, so the innermost usual match
    // may be the box around a whole list of them, and pressing its middle
    // presses another item. (This reference used to stop at that box, too.)
    // The matches in it that are one of several alike stand for it, each at the
    // level where it is; so does an only child that its middle misses.
    const letters = raw => squash(raw).toLowerCase().replace(/\s/g, '');
    const itemsIn = el => {
        if (Array.from(el.childNodes).some(node => node.nodeType === Node.TEXT_NODE && holdsNeedle(squash(node.data)))) return [el];
        const isItem = part => (part.localName.includes('-') || ['article', 'section'].includes(part.localName)) && part instanceof HTMLElement;
        const pressable = part => part.getBoundingClientRect().width > 0 && part.getBoundingClientRect().height > 0
            && (getComputedStyle(part).pointerEvents !== 'none' || getComputedStyle(el).pointerEvents === 'none');
        const parts = Array.from(el.querySelectorAll('*')).filter(part => isItem(part)
            && letters(part.textContent).includes(letters(needle))
            && part.checkVisibility({ visibilityProperty: true }) && matches(part));
        const items = parts.filter(part => !parts.some(other => other !== part && part.contains(other))).map(part => {
            // From the match outwards, up to but without `el`.
            const path = [];
            for (let up = part; up !== el; up = up.parentElement) path.push(up);
            const alike = up => Array.from(up.parentElement.children).filter(other => other.localName === up.localName).length > 1;
            const level = path.findIndex((up, i) => alike(up) && path.slice(0, i + 1).some(up => isItem(up) && pressable(up)));
            const item = level < 0 ? el : path.slice(0, level + 1).findLast(up => isItem(up) && pressable(up));
            const inside = item === el ? path : path.slice(0, path.indexOf(item));
            const whole = item.getBoundingClientRect();
            const box = part.getBoundingClientRect();
            const [x, y] = [(whole.left + whole.right) / 2, (whole.top + whole.bottom) / 2];
            const missed = x < box.left || x > box.right || y < box.top || y > box.bottom;
            return missed && pressable(part) && inside.every(up => up.parentElement.children.length === 1) ? part : item;
        });
        const innermost = Array.from(new Set(items)).filter(item => !items.some(other => other !== item && item.contains(other)));
        return innermost.length ? innermost : [el];
    };

    // The box around a drawing gives way to the drawing's labels that show the
    // text. (This reference used to stop at that box.)
    const labelsIn = el => {
        if (isControl(el) || el.localName === 'label'
            || Array.from(el.childNodes).some(node => node.nodeType === Node.TEXT_NODE && holdsNeedle(squash(node.data)))) return [el];
        const middle = of => {
            const { left, right, top, bottom } = of.getBoundingClientRect();
            return [(left + right) / 2, (top + bottom) / 2];
        };
        let labels = Array.from(el.querySelectorAll('text')).filter(label => label.ownerSVGElement
            && label.getBoundingClientRect().width > 0 && label.getBoundingClientRect().height > 0
            && [label.ownerSVGElement, ...label.ownerSVGElement.querySelectorAll('*')].some(part => getComputedStyle(part).pointerEvents !== 'none')
            && letters(label.textContent).includes(letters(needle))
            && label.checkVisibility({ visibilityProperty: true }) && holdsNeedle(squash(drawn(label))));
        // Of labels drawn at one place, the last.
        const alike = (one, other) => squash(one.textContent) === squash(other.textContent)
            && middle(one).map(Math.round).join() === middle(other).map(Math.round).join();
        labels = labels.filter((label, i) => !labels.slice(i + 1).some(later => alike(label, later)));
        const seen = labels.filter(label => label.checkVisibility({ opacityProperty: true }));
        if (seen.length) labels = seen;
        const [x, y] = middle(el);
        const inside = labels.length === 1 && [labels[0].getBoundingClientRect()]
            .some(({ left, right, top, bottom }) => x > left && x < right && y > top && y < bottom);
        return labels.length && !inside ? labels : [el];
    };

    // Every other element that shows the text and has it in a text of its own,
    // or has a part of it and holds no element that shows it all. Of those, the
    // innermost.
    const wider = () => {
        const UNSHOWN = 'head,script,style,noscript,template,title,select,datalist,textarea,canvas,video,audio,object,iframe';
        const has = raw => mode === 'exact' ? squash(raw) === needle : squash(raw).toLowerCase().includes(needle);
        const shows = el => has(shadowOf(el) || !(el instanceof HTMLElement) ? drawn(el) : shown(el, el => el.innerText, has));
        const visible = deepAll('*').filter(el => el.checkVisibility({ visibilityProperty: true }));
        const showing = visible.filter(shows);
        const around = found => new Set(found.flatMap(el => {
            const out = [];
            for (let up = parentOf(el); up; up = parentOf(up)) out.push(up);
            return out;
        }));
        const part = raw => {
            const [mine, all] = [squash(raw).toLowerCase(), needle.toLowerCase()];
            return all.includes(mine) || Array.from(all, (_, i) => i).slice(1)
                .some(i => mine.endsWith(all.slice(0, i)) || mine.startsWith(all.slice(i)));
        };
        // `innerText` is what is shown, unless a shadow root shows it.
        const shadowed = allRoots().length > 1;
        const outer = around(visible.filter(el => shows(el) || (shadowed && has(drawn(el)))));
        const own = el => [...el.childNodes, ...(shadowOf(el)?.childNodes || [])]
            .filter(node => node.nodeType === Node.TEXT_NODE && squash(node.data)).map(node => node.data);
        const standing = showing.filter(el => !el.matches(CONTROL + ',' + STATIC + ',option') && !el.closest(UNSHOWN)
            && (own(el).some(has) || (own(el).some(part) && !outer.has(el))));
        const holders = around(standing);
        return standing.filter(el => !holders.has(el));
    };
    return { usual: controls.length ? controls : Array.from(targets).flatMap(itemsIn), labelsIn, wider };
}
