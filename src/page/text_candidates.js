function(text, mode, inScope = () => true) {
    // The one text matcher, behind text locators. `deepAll`, `allRoots`,
    // `shadowOf`, `slotted`, `drawn` and `spelledIn` come from the enclosing resolve.js,
    // which reaches open shadow roots and the closed ones CDP hands it.
    //
    // Returns the matches among controls and the usual text elements (`usual`),
    // a function that takes a match for the labels of a drawing in it (`labelsIn`),
    // and one that looks in every other element (`wider`), for a page where the
    // usual ones hold no match.
    //
    // A match is the innermost rendered element whose text matches: never an
    // ancestor that merely contains it (`<div onclick><button>Buy now</button>`
    // is the button; `<body onclick><p>Welcome</p>` is the paragraph), and
    // never an element that is not rendered (a hidden mobile menu's "Login"
    // does not make the visible one ambiguous). A match whose nearest control
    // (link, button, [onclick], ...) shows exactly the same text is that
    // control: `<button><span>Save</span></button>` is the button. When any
    // match is a control, only controls are returned.
    //
    // Runs of whitespace, line breaks and no-break spaces included, read as
    // one space: "Sign&nbsp;In" and "Sign<br>In" both match "Sign In".
    // Composed and decomposed accents compare equal, and soft hyphens, zero-width
    // spaces and direction marks (`unseen`) are not text. Most text is printable ASCII with single
    // spaces already, which stays as it is.
    const needle = mode === 'exact' ? squash(text) : squash(text).toLowerCase();
    const read = (el, inner = el.innerText) => shownText(el, squash(String(inner || el.textContent || el.value || '')), inner);
    const texts = new Map();
    const textOf = el => {
        if (!texts.has(el)) texts.set(el, read(el));
        return texts.get(el);
    };
    const CONTROL = 'a,button,input[type="submit"],input[type="button"],[role="button"]:not(body,html),[onclick]:not(body,html)';
    const isControl = el => el.matches(CONTROL);
    const STATIC = 'label,span,div,p,h1,h2,h3,h4,h5,h6,li,td,th,dt,dd,legend,summary,caption,figcaption,b,strong,em,i,small,mark,code';
    const rendered = el => el.checkVisibility({ visibilityProperty: true });
    const parentOf = el => el.parentElement || el.getRootNode().host || null;
    // Reading `innerText` costs the element's whole subtree, so reading every
    // wrapper would read the page once per nesting level. An element's rendered
    // text is part of that of every ancestor in its document or shadow root,
    // which rules most wrappers out unread. Only spacing can differ between the
    // two, and at the element's edges a mark that composes with the letter
    // before it, or the final sigma. `key` drops all of those; `mayHold` needs
    // it only for text that has the last two.
    const key = s => squash(s).normalize('NFD').replace(/[\s\p{M}]/gu, '').toLowerCase().toUpperCase();
    const needleKey = key(needle);
    // The start is enough to look for, and a long pattern overflows RegExp.
    const start = Array.from(needle.toLowerCase().replace(/\s/g, '')).slice(0, 100);
    const spaced = new RegExp(start.map(c => c.replace(/[\\^$.*+?()[\]{}|]/, '\\$&')).join(`[\\s${UNSEEN}]*`));
    const mayHold = s => /[\p{M}\u03A3\u1160-\u11FF]/u.test(s)
        ? key(s).includes(needleKey)
        : spaced.test(s.normalize('NFC').toLowerCase());
    const matches = raw => mode === 'exact' ? raw === needle : raw.toLowerCase().includes(needle);
    // Whether `el`, whose `innerText` is empty, holds the text only out of sight:
    // a spinner's box over content that is not shown yet. Not an icon that the
    // text names, in the <title> of its drawing or, for one to press, hidden in it.
    const onlyHolds = el => !!el.textContent && !matches(squash(drawn(el)))
        && !(isControl(el) || el.localName === 'label' || getComputedStyle(el).cursor === 'pointer')
        && !Array.from(el.querySelectorAll('svg title')).some(title =>
            matches(squash(title.textContent)) && rendered(title.parentElement));
    // The choices of a drop-down are not drawn until it opens, but for the
    // chosen one, yet `innerText` around it holds them all. Those of a list box
    // are drawn, and are candidates themselves.
    const drawsChoices = select => {
        for (const option of select.options) {
            if (rendered(option)) return true;
            if (getComputedStyle(option).display !== 'none') return false;
        }
        return false;
    };
    // The `innerText` of a drop-down that shows its chosen one, or ''.
    const choices = new Map();
    const choicesOf = select => {
        if (!choices.has(select)) choices.set(select, rendered(select) && !drawsChoices(select) ? select.innerText : '');
        return choices.get(select);
    };
    const chosen = select => select.selectedOptions?.[0]?.text || '';
    const LISTS = 'select,datalist';
    const listsIn = el => el.matches(LISTS) ? [el] : el.querySelectorAll(LISTS);
    // The `innerText` of `el`, which is `inner`, less the choices not drawn.
    const innerLess = (el, inner) => {
        let kept = '';
        let from = 0;
        for (const list of listsIn(el)) {
            const all = choicesOf(list);
            const at = all ? inner.indexOf(all, from) : -1;
            if (at < 0) continue;
            kept += `${inner.slice(from, at)} ${chosen(list)} `;
            from = at + all.length;
        }
        return kept + inner.slice(from);
    };
    // The same for its `textContent`.
    const contentLess = node => {
        if (node.nodeType !== Node.ELEMENT_NODE) return node.nodeType === Node.TEXT_NODE ? node.data : '';
        if (node.matches(LISTS)) return !rendered(node) ? '' : drawsChoices(node) ? node.textContent : chosen(node);
        return node.querySelector(LISTS) ? Array.from(node.childNodes, contentLess).join('') : node.textContent;
    };
    // The text of `el`, read as `raw`, as far as a match goes.
    const shownText = (el, raw, inner) => !el.firstElementChild || !matches(raw) || !listsIn(el).length ? raw
        : squash(inner ? innerLess(el, inner) : contentLess(el));
    const LISTED = 'select[multiple] option,select[size] option'
        + (CSS.supports('selector(select:open)') ? ',select:open option' : '');
    const USUAL = CONTROL + ',' + STATIC + ',' + LISTED;
    const candidates = deepAll(USUAL);
    const lacks = lacking(text);
    // The text of a web component is its host's, shown by a <slot> in the
    // control or label of its shadow root, whose own `innerText` lacks it.
    // Not where a host is a candidate itself: that one has the text.
    const slots = new Map();
    for (const el of candidates) {
        if (!(isControl(el) || el.localName === 'label') || !slotted(el)) continue;
        let host = el.getRootNode().host;
        while (host && !host.matches(USUAL)) host = host.getRootNode().host;
        if (host) continue;
        slots.set(el, Array.from(el.querySelectorAll('slot')).flatMap(slot => slot.assignedNodes({ flatten: true })));
        texts.set(el, squash(drawn(el)));
    }
    // For each candidate, the outermost one around it since the last change of
    // subtree or shadow root.
    let top = null;
    const tops = candidates.map(el => top = top?.contains(el) ? top : el);
    // Whether text inside such an outermost candidate can match: rendered text
    // (`shown`), or else any text (`held`), since an element that renders none
    // is matched by its `textContent`.
    const probed = new Map();
    const ruledOut = new Map();
    const rulesOut = top => {
        if (!ruledOut.has(top)) ruledOut.set(top, lacks(top.textContent));
        return ruledOut.get(top);
    };
    const probe = top => {
        if (!probed.has(top)) {
            const inner = top.innerText;
            const shown = !(top instanceof HTMLElement)
                || (mayHold(inner) && mayHold(innerLess(top, inner)));
            probed.set(top, { shown, held: !shown && mayHold(top.textContent) });
        }
        return probed.get(top);
    };
    // Innermost first. `holders` hold a match, crossing shadow roots, and are
    // dropped; `excluded` render text that rules them out.
    const holders = new Set();
    const excluded = new Set();
    const found = [];
    for (let i = candidates.length - 1; i >= 0; i--) {
        const el = candidates[i];
        if (slots.has(el)) {
            const raw = textOf(el);
            if (matches(raw) && !holders.has(el)
                && rendered(el) && !slots.get(el).some(node => holders.has(node) || found.includes(node))) {
                found.push(el);
                for (let up = parentOf(el); up && !holders.has(up); up = parentOf(up)) holders.add(up);
            }
            continue;
        }
        if (!el.value && rulesOut(tops[i])) continue;
        // One that holds no other candidate is only read, below.
        const around = tops[i] !== el || probed.has(el) ? probe(tops[i]) : null;
        const shown = !around || around.shown;
        if (!shown && !around.held && !el.value) continue;
        if (holders.has(el) || (excluded.has(el) && el instanceof HTMLElement)) continue;
        if (!shown && !el.value && !mayHold(el.textContent)) continue;
        const inner = el.innerText;
        const raw = read(el, inner);
        if (matches(raw)) {
            if (!rendered(el) || (!inner && onlyHolds(el))) continue;
            found.push(el);
            texts.set(el, raw);
            for (let up = parentOf(el); up && !holders.has(up); up = parentOf(up)) holders.add(up);
        } else if (inner && (!shown || mode === 'exact') && el.parentElement
            && !excluded.has(el.parentElement) && rendered(el)) {
            const own = key(inner);
            if (!own || (shown && needleKey.includes(own))) continue;
            // A text missing only from `tops[i]` says nothing of what is around it.
            const end = shown ? null : tops[i].parentElement;
            for (let up = el.parentElement; up !== end && !excluded.has(up); up = up.parentElement) excluded.add(up);
        }
    }
    found.reverse();
    const targets = new Set();
    for (const el of found) {
        if (!inScope(el)) continue;
        let target = el;
        if (!isControl(el)) {
            const own = textOf(el);
            for (let up = parentOf(el); up && inScope(up); up = parentOf(up)) {
                if (isControl(up)) {
                    if (textOf(up) === own) target = up;
                    break;
                }
            }
        }
        targets.add(target);
    }
    const controls = Array.from(targets).filter(isControl);

    // A custom element, an <article> and a <section> are no usual text elements,
    // so in a list of them the match above is what is around the list, whose
    // middle is another item. Such a match gives way to the item that shows the
    // text: the innermost such element around it that has a sibling of its kind.
    // Parts that differ, such as an icon beside its label, are one thing, and that
    // is what is around them. So is an only child, unless the middle of what is
    // around it misses it.
    const listed = el => el instanceof HTMLElement && /-|^(article|section)$/.test(el.localName);
    const letters = s => squash(s).toLowerCase().replace(/\s/g, '');
    const needleLetters = letters(needle);
    const isPeer = el => {
        for (const way of ['nextElementSibling', 'previousElementSibling']) {
            for (let other = el[way]; other; other = other[way]) {
                if (other.localName === el.localName) return true;
            }
        }
        return false;
    };
    // Text of its own is no item's.
    const standsIn = el => Array.from(el.childNodes).some(node => node.nodeType === Node.TEXT_NODE && matches(squash(node.data)));
    const itemsIn = el => {
        if (!el.firstElementChild || standsIn(el)) return [el];
        const around = new Set();
        const items = new Set();
        const lets = getComputedStyle(el).pointerEvents === 'none';
        // One that has no box of its own, or lets the pointer through, takes no press.
        const pressable = part => {
            const { width, height } = part.getBoundingClientRect();
            return width > 0 && height > 0 && (lets || getComputedStyle(part).pointerEvents !== 'none');
        };
        // What a link stretched over a whole card covers takes no press either:
        // the card does.
        let stretched = null;
        const covered = part => {
            stretched ??= Array.from(el.querySelectorAll('a,button'), control => {
                if (getComputedStyle(control).position === 'absolute') return control;
                const fills = pseudo => {
                    const { position, top, right, bottom, left } = getComputedStyle(control, pseudo);
                    return position === 'absolute' && [top, right, bottom, left].every(side => side === '0px');
                };
                if (!fills('::after') && !fills('::before')) return null;
                return getComputedStyle(control).position === 'static' ? control.offsetParent : control;
            }).filter(Boolean).map(cover => [cover, cover.getBoundingClientRect()]);
            const { left, right, top, bottom } = part.getBoundingClientRect();
            const [x, y] = [(left + right) / 2, (top + bottom) / 2];
            return stretched.some(([cover, box]) => !part.contains(cover)
                && x > box.left && x < box.right && y > box.top && y < box.bottom);
        };
        const itemOf = part => {
            let item = null;
            for (let up = part; up !== el; up = up.parentElement) {
                if (listed(up) && pressable(up)) item = up;
                if (item && isPeer(up)) return item;
            }
            return null;
        };
        const missedBy = (whole, part) => {
            for (let up = part; up !== whole; up = up.parentElement) {
                if (up.parentElement.childElementCount > 1) return false;
            }
            const { left, right, top, bottom } = whole.getBoundingClientRect();
            const box = part.getBoundingClientRect();
            const [x, y] = [(left + right) / 2, (top + bottom) / 2];
            return x < box.left || x > box.right || y < box.top || y > box.bottom;
        };
        for (const part of Array.from(el.querySelectorAll('*')).reverse()) {
            if (!listed(part) || around.has(part) || !letters(part.textContent).includes(needleLetters)
                || !rendered(part) || !matches(read(part)) || (!part.innerText && onlyHolds(part))) continue;
            for (let up = part.parentElement; up !== el && !around.has(up); up = up.parentElement) around.add(up);
            const own = itemOf(part);
            const item = own && !covered(own) ? own : el;
            items.add(item !== part && pressable(part) && missedBy(item, part) ? part : item);
        }
        // Innermost here too.
        for (const item of Array.from(items)) {
            for (let up = item; up !== el;) items.delete(up = up.parentElement);
        }
        return items.size ? Array.from(items).reverse() : [el];
    };

    // Nor is a label of a drawing (a chart's legend, a node of a diagram) a usual
    // text element, so the match above is the box around the drawing, whose middle
    // is something else. The labels that show the text stand for such a box.
    const labelsIn = el => {
        if (isControl(el) || el.localName === 'label' || standsIn(el)) return [el];
        // Where all of a drawing lets the pointer through, the box takes the press.
        const passing = new Map();
        const passes = svg => {
            const lets = part => getComputedStyle(part).pointerEvents === 'none';
            if (!passing.has(svg)) passing.set(svg, lets(svg) && Array.from(svg.querySelectorAll('*')).every(lets));
            return passing.get(svg);
        };
        const labels = new Map();
        for (const label of el.querySelectorAll('svg text')) {
            if (!letters(label.textContent).includes(needleLetters) || !rendered(label) || !matches(squash(drawn(label)))) continue;
            const { left, right, top, bottom } = label.getBoundingClientRect();
            if (left === right || top === bottom || passes(label.ownerSVGElement)) continue;
            // One drawn twice in its place, first as an outline, is one label.
            const [x, y] = [(left + right) / 2, (top + bottom) / 2].map(Math.round);
            labels.set(`${x} ${y} ${squash(label.textContent)}`, label);
        }
        const all = Array.from(labels.values());
        const opaque = all.filter(label => label.checkVisibility({ opacityProperty: true }));
        const found = opaque.length ? opaque : all;
        if (found.length === 1) {
            const { left, right, top, bottom } = el.getBoundingClientRect();
            const box = found[0].getBoundingClientRect();
            const [x, y] = [(left + right) / 2, (top + bottom) / 2];
            if (x > box.left && x < box.right && y > box.top && y < box.bottom) return [el];
        }
        return found.length ? found : [el];
    };

    // Text can also stand right in any other element: a <pre>, a <section>, a
    // custom element, <body>. Of those, the innermost rendered one whose text
    // matches counts, and only if some of the match is text of its own: a <tr>
    // or <ul> that merely joins the texts of others is none.
    //
    // Their text is not shown as text of the page.
    const UNSHOWN = new Set(['head', 'script', 'style', 'noscript', 'template', 'title', 'select', 'datalist',
        'textarea', 'canvas', 'video', 'audio', 'object', 'iframe']);
    const standing = roots => {
        const shows = el => {
            if (shadowOf(el) || !(el instanceof HTMLElement)) return squash(drawn(el));
            const inner = el.innerText;
            return shownText(el, squash(inner), inner);
        };
        const ownText = el => {
            const own = [];
            for (const node of [el, shadowOf(el)]) {
                for (let child = node?.firstChild; child; child = child.nextSibling) {
                    if (child.nodeType === Node.TEXT_NODE && /\S/.test(child.data)) own.push(child);
                }
            }
            return own;
        };
        // Whether the needle takes in all of `own`, starts at its end or ends at
        // its start.
        const letters = needle.toLowerCase();
        const shares = own => {
            own = own.toLowerCase();
            if (letters.includes(own)) return true;
            for (let i = 1; i < letters.length; i++) {
                if (own.endsWith(letters.slice(0, i)) || own.startsWith(letters.slice(i))) return true;
            }
            return false;
        };
        // `textContent` costs next to nothing, so while a word of the text is
        // nowhere, waiting for it costs no walk. (It lacks what only
        // `text-transform` spells.) By word, since what is not rendered can
        // stand between them.
        const source = roots.length === 1 ? (document.documentElement?.textContent ?? '').normalize('NFC').toLowerCase() : '';
        if (source && !new RegExp(`[\\p{M}\\u03C2\\u03C3\\u1160-\\u11FF${UNSEEN}]`, 'u').test(source)
            && !needle.toLowerCase().split(' ').every(word => source.includes(word))) return [];
        const holding = new Set();
        const seen = new Set(candidates);
        const add = el => !seen.has(el) && ownText(el).length && holding.add(el);
        for (const root of roots) {
            // What a shadow root shows is not in the text of what is around its
            // host, which may thus have been passed over.
            if (root.host) add(root.host);
            for (let el = root.firstElementChild, next; el; el = next) {
                next = null;
                // Nothing inside an element that was read and lacks the text
                // has it, so a page inside a <div> is not walked at all.
                const read = probed.get(el);
                if (!UNSHOWN.has(el.localName) && (!read || read.shown || read.held)) {
                    add(el);
                    next = el.firstElementChild;
                }
                for (let up = el; up && !next; up = up.parentElement) next = up.nextElementSibling;
            }
        }
        // Reading the page once is cheaper than reading many elements.
        const absent = holding.size > 20 && !mayHold(document.body?.innerText ?? '');
        const around = new Set();
        const found = [];
        for (const el of Array.from(holding).reverse()) {
            if (around.has(el) || (absent && el instanceof HTMLElement && !shadowOf(el) && el.getRootNode() === document)) continue;
            if (!rendered(el) || !matches(shows(el))) continue;
            const own = ownText(el).map(node => squash(node.data)).filter(Boolean);
            // A text spread over several elements is not `el`'s when a child
            // shows it all. (`innerText` lacks what shadow roots inside show.)
            if (!own.some(matches) && (!own.some(shares) || Array.from((shadowOf(el) || el).children).some(child =>
                rendered(child) && (matches(shows(child)) || (roots.length > 1 && matches(squash(drawn(child)))))))) continue;
            found.push(el);
            for (let up = parentOf(el); up && !around.has(up); up = parentOf(up)) around.add(up);
        }
        // Back in composed order.
        if (found.length < 2 || roots.length === 1) return found.reverse();
        const matched = new Set(found);
        return deepAll('*').filter(el => matched.has(el));
    };

    // Last, text that CSS shows in other letters, as the page spells it. Here too
    // the innermost element counts, or the control that shows just that.
    const spelled = roots => {
        const read = new Map();
        for (const run of roots.flatMap(root => spelledIn(root, needleLetters, letters))) {
            let el = run[0].parentElement;
            while (el && !el.contains(run[run.length - 1])) el = el.parentElement;
            if (!el || read.has(el)) continue;
            const own = el.matches(USUAL) || run.some(node => node.parentElement === el);
            read.set(el, own && !el.closest(Array.from(UNSHOWN).join()) && matches(squash(drawn(el))));
        }
        const found = Array.from(read.keys()).filter(el => read.get(el));
        const around = new Set();
        for (const el of found) {
            for (let up = parentOf(el); up && !around.has(up); up = parentOf(up)) around.add(up);
        }
        const all = new Set(found.filter(el => inScope(el) && !around.has(el)).map(el => {
            const control = el.closest(CONTROL);
            return control && inScope(control) && squash(drawn(control)) === squash(drawn(el)) ? control : el;
        }));
        const some = Array.from(all).filter(isControl);
        return some.length ? some : Array.from(all);
    };

    const wider = () => {
        const roots = allRoots();
        const found = standing(roots);
        return found.length ? found : spelled(roots);
    };
    return { usual: controls.length ? controls : Array.from(targets).flatMap(itemsIn), labelsIn, wider };
}
