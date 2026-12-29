function(role, name, exact) {
    // Elements by the role and name that Chrome's accessibility tree gives
    // them, for a role query that `roleOf` and `nameOf` of the enclosing
    // resolve.js answer with nothing. Those take the first `role` token as it
    // is and a control's text from `innerText`, which lacks what its images,
    // icons and inner controls are called and what style sheets add.
    const ROLES = new Set(ARIA_ROLES);
    const FOCUSABLE = 'a[href],button,input,select,textarea,[tabindex]';
    // The first token that is a role; `none` does not hold on a control.
    const exposedRole = el => {
        for (const token of (el.getAttribute('role') || '').toLowerCase().split(/\s+/)) {
            if (token === 'none' || token === 'presentation') {
                if (el.matches(FOCUSABLE)) break;
                return token;
            }
            if (ROLES.has(token) || /^(doc|graphics)-./.test(token)) return token;
        }
        switch (el.localName) {
            case 'input': return el.type === 'file' ? 'button' : implicitRole(el);
            case 'td': return el.closest('table')?.matches('[role=grid],[role=treegrid]') ? 'gridcell' : 'cell';
            case 'th': {
                const scope = el.getAttribute('scope');
                const row = scope ? /^row/i.test(scope)
                    : !el.closest('thead') && !el.previousElementSibling && el.nextElementSibling?.localName === 'td';
                return row ? 'rowheader' : 'columnheader';
            }
            case 'search': case 'figure': return el.localName;
            case 'address': return 'group';
            default: return implicitRole(el);
        }
    };

    const candidates = everything().filter(el => exposedRole(el) === role);
    if (name == null) return candidates.filter(el => !hidden(el));

    // Names are compared without what Unicode writes in more than one way.
    // This only rules elements out; `same` decides.
    const fold = s => {
        if (/^[\x00-\x7F]*$/.test(s)) return s.toLowerCase();
        return s.normalize('NFD').toLowerCase().replace(/[\p{M}\u00AD\u200B\u2060\uFEFF]/gu, '').replace(/ς/g, 'σ');
    };
    const words = fold(squash(name)).split(' ').filter(Boolean);
    const strings = content => (content.match(/"(?:[^"\\]|\\.)*"/g) || [])
        .map(part => part.slice(1, -1).replace(/\\(.)/g, '$1')).join('');

    const letters = Array.from(words.join(''));
    const spells = text => {
        const folded = fold(text);
        return letters.some(letter => folded.includes(letter));
    };
    // Whether a style sheet may add any letter of the name. Asking each element
    // for its ::before and ::after costs more than all the rest.
    const adds = () => {
        const rules = sheet => Array.prototype.some.call(sheet.cssRules, rule => {
            const content = rule.style?.content;
            if (content && (/(attr|var)\(/.test(content) || spells(strings(content)))) return true;
            return (rule.styleSheet && rules(rule.styleSheet)) || (rule.cssRules?.length && rules(rule));
        });
        try {
            return allRoots().some(root => [...root.styleSheets, ...root.adoptedStyleSheets].some(rules));
        } catch {
            return true; // A sheet of another site, which cannot be read.
        }
    };
    const large = everything().length > 2000;
    const generates = !large || adds();
    const generated = (el, pseudo) => {
        if (!generates) return '';
        const { content } = getComputedStyle(el, pseudo);
        if (content === 'none' || content === 'normal') return '';
        // `content: "★" / "Favourite"` brings its own alternative.
        const alternative = content.lastIndexOf('" / ');
        return strings(alternative < 0 ? content : content.slice(alternative + 4));
    };
    // On a large page most elements are ruled out by the words of their raw
    // text and of the attributes, values and labels (`given`) in them, unless
    // something else (`null`) can name them: other elements, a shadow root, or
    // a style sheet that adds letters of the name.
    let mayMatch = () => true;
    if (large) {
        const REFERS = 'slot,[aria-labelledby],[aria-owns]';
        const NAMING = ['aria-label', 'alt', 'title', 'placeholder', 'aria-placeholder', 'label'];
        const GIVES = `input,textarea,select,${NAMING.map(attribute => `[${attribute}]`)}`;
        const refers = el => el.matches(REFERS) || shadowOf(el);
        const sources = unshadowed() ? deepAll(`${REFERS},${GIVES}`) : everything().filter(el => refers(el) || el.matches(GIVES));
        const given = new Map(candidates.map(el => [el, []]));
        const tell = (source, text) => {
            for (let el = source; el; el = el.parentElement || el.getRootNode().host) given.get(el)?.push(text);
        };
        for (const source of sources) {
            let text = null;
            if (!refers(source)) {
                text = typeof source.value === 'string' ? source.value : '';
                for (const attribute of NAMING) {
                    const value = source.getAttribute(attribute);
                    if (value) text += ` ${value}`;
                }
                text = fold(text);
            }
            if (text !== null && !words.some(word => text.includes(word))) continue;
            tell(source, text);
        }
        if (generates) {
            const inside = new Set();
            for (const el of everything()) {
                if (!given.has(el) && !inside.has(el.parentElement || el.getRootNode().host)) continue;
                inside.add(el);
                if (spells(generated(el, '::before') + generated(el, '::after'))) tell(el, null);
            }
        }
        mayMatch = el => {
            const texts = given.get(el);
            if (texts.includes(null) || labelsFor(el).length) return true;
            texts.push(fold(el.textContent));
            return words.every(word => texts.some(text => text.includes(word)));
        };
    }

    // What an element's content reads as. Each element is read once, however
    // many named ones it stands in: apart for `aria-labelledby`, which is not
    // followed twice, and without the control (`skip`) that its label names.
    const read = [new Map(), new Map()];
    let following = 0;
    let skip = null;
    const reading = new Set();
    const inner = el => {
        const known = read[following];
        const whole = !skip || !el.contains(skip);
        if (whole && known.has(el)) return known.get(el);
        if (reading.has(el)) return '';
        reading.add(el);
        const slotted = el.localName === 'slot' ? el.assignedNodes({ flatten: true }) : [];
        let out = generated(el, '::before');
        for (const child of slotted.length ? slotted : (shadowOf(el) || el).childNodes) out += alternative(child);
        for (const owned of targets(el, 'aria-owns')) out += alternative(owned);
        out += generated(el, '::after');
        reading.delete(el);
        if (whole) known.set(el, out);
        return out;
    };
    const targets = (el, attribute) => {
        const root = el.getRootNode();
        return (el.getAttribute(attribute) || '').split(/\s+/).filter(Boolean)
            .map(id => root.getElementById?.(id) || document.getElementById(id)).filter(Boolean);
    };
    const referred = el => {
        if (following || !el.hasAttribute('aria-labelledby')) return '';
        following = 1;
        const text = squash(targets(el, 'aria-labelledby').map(target => alternative(target, true)).join(' '));
        following = 0;
        return text;
    };
    // One node's part in a name. A hidden one has none, unless
    // `aria-labelledby` points right at it.
    const alternative = (el, pointedAt) => {
        if (el.nodeType === Node.TEXT_NODE) return el.data;
        if (el.nodeType !== Node.ELEMENT_NODE || el === skip) return '';
        const tag = el.localName;
        if (tag === 'script' || tag === 'style' || tag === 'template') return '';
        const display = tag === 'slot' ? 'contents' : getComputedStyle(el).display;
        if (!pointedAt && (el.getAttribute('aria-hidden') === 'true'
            || (display !== 'contents' && !el.checkVisibility({ visibilityProperty: true })))) return '';
        const title = el.getAttribute('title') || '';
        const spaced = text => ` ${text} `;
        const label = referred(el) || squash(el.getAttribute('aria-label'));
        if (label) return spaced(label);
        if (tag === 'br') return ' ';
        if (tag === 'img' || tag === 'area' || (tag === 'input' && el.type === 'image')) return spaced(el.getAttribute('alt') ?? title);
        if (tag === 'input' || tag === 'textarea') {
            return ['checkbox', 'radio', 'hidden', 'file', 'password'].includes(el.type) ? '' : spaced(el.value);
        }
        if (tag === 'select') return spaced(Array.from(el.selectedOptions, option => option.label).join(' '));
        const caption = tag === 'svg' && Array.from(el.children).find(child => child.localName === 'title');
        const text = (caption && caption.textContent) || inner(el) || (pointedAt ? el.textContent : '');
        const out = squash(text) ? text : spaced(title);
        return display === 'inline' || display === 'contents' ? out : spaced(out);
    };
    const labels = el => {
        skip = el;
        const text = squash(labelsFor(el).map(inner).join(' '));
        skip = null;
        return text;
    };
    const exposedName = el => {
        const given = referred(el) || squash(el.getAttribute('aria-label')) || labels(el);
        if (given) return given;
        const tag = el.localName;
        if (tag === 'option' || tag === 'optgroup') return squash(el.label);
        const caption = { fieldset: 'legend', table: 'caption', figure: 'figcaption', svg: 'title' }[tag];
        const child = caption && Array.from(el.children).find(child => child.localName === caption);
        if (child) return squash(inner(child)) || squash(child.textContent);
        return (fromContent.has(role) && !['input', 'select', 'textarea'].includes(tag) && squash(inner(el)))
            || squash(el.getAttribute('title')) || squash(el.getAttribute('placeholder') || el.getAttribute('aria-placeholder'));
    };
    return withoutInner(candidates.filter(el => mayMatch(el) && !hidden(el)
        && (same(exposedName(el), name, exact) || (roleOf(el) !== role && same(nameOf(el, role), name, exact)))));
}
