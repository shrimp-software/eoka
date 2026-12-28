// The text matcher written the plain way: read every candidate, then keep the
// innermost matches. `text_candidates.js` must return the same elements, both
// among controls and usual text elements and, where those hold none, among all
// others.
function(text, mode) {
    const squash = s => s.normalize('NFC').replace(/[\u00AD\u200B\u2060\uFEFF]/g, '').replace(/\s+/g, ' ').trim();
    const needle = mode === 'exact' ? squash(text) : squash(text).toLowerCase();
    const matches = el => mode === 'exact' ? textOf(el) === needle : textOf(el).toLowerCase().includes(needle);
    const CONTROL = 'a,button,input[type="submit"],input[type="button"],[role="button"],[onclick]';
    const isControl = el => el.matches(CONTROL) && el.localName !== 'body' && el.localName !== 'html';
    const STATIC = 'label,span,div,p,h1,h2,h3,h4,h5,h6,li,td,th,dt,dd,legend,summary,caption,figcaption,b,strong,em,i,small,mark,code';
    const parentOf = el => el.parentElement || el.getRootNode().host || null;
    // A control or label with slots, in a component that is no candidate
    // itself, is read as drawn, and does not hold what matches in its slots.
    const hostsOf = el => el.getRootNode().host ? [el.getRootNode().host, ...hostsOf(el.getRootNode().host)] : [];
    const component = el => slotted(el) && (isControl(el) || el.localName === 'label')
        && !hostsOf(el).some(host => host.matches(CONTROL + ',' + STATIC));
    const textOf = el => squash(component(el) ? drawn(el) : el.innerText || el.textContent || el.value || '');
    const found = deepAll(CONTROL + ',' + STATIC).filter(el => isControl(el) || el.matches(STATIC))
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

    // Every other element that shows the text and has it in a text of its own,
    // or has a part of it and holds no element that shows it all. Of those, the
    // innermost.
    const wider = () => {
        const UNSHOWN = 'head,script,style,noscript,template,title,select,datalist,textarea,canvas,video,audio,object,iframe';
        const has = raw => mode === 'exact' ? squash(raw) === needle : squash(raw).toLowerCase().includes(needle);
        const shows = el => has(shadowOf(el) || !(el instanceof HTMLElement) ? drawn(el) : el.innerText);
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
        const outer = around(visible.filter(el => shows(el) || has(drawn(el))));
        const own = el => [...el.childNodes, ...(shadowOf(el)?.childNodes || [])]
            .filter(node => node.nodeType === Node.TEXT_NODE && squash(node.data)).map(node => node.data);
        const standing = showing.filter(el => !el.matches(CONTROL + ',' + STATIC) && !el.closest(UNSHOWN)
            && (own(el).some(has) || (own(el).some(part) && !outer.has(el))));
        const holders = around(standing);
        return standing.filter(el => !holders.has(el));
    };
    return { usual: controls.length ? controls : Array.from(targets), wider };
}
