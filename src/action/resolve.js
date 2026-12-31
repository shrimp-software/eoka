function(query, pick, scope, ...closed) {
    // Closed shadow roots, which this world cannot reach from their hosts,
    // come in from CDP; open roots are read from their hosts. One that came in
    // stays its host's for good, so a later look (`query.closed`) brings only new ones.
    const kept = globalThis.eokaClosedRoots ??= new WeakMap();
    for (const root of closed) kept.set(root.host, root);
    const withClosed = Boolean(closed.length || query.closed);
    const closedOf = withClosed ? kept : new WeakMap();
    const shadowOf = el => el.shadowRoot || closedOf.get(el);
    // Every element of a document or shadow root, in order. Wrapping each for
    // this world is most of what a look at a large page costs, so those of a
    // large root are held until anything in it is added, removed or moved.
    // Adding a shadow root is no such change: `treeOf` asks the elements again.
    const elementsIn = root => {
        const held = globalThis.eokaElements ??= new WeakMap();
        const last = held.get(root);
        if (last) {
            if (!last.observer.takeRecords().length && last.elements[0] === root.firstElementChild) return last.elements;
            last.drop();
        }
        const list = root.querySelectorAll('*');
        const elements = [];
        for (let i = 0, count = list.length; i < count; i++) elements.push(list[i]);
        if (elements.length >= 2000) {
            const drop = () => {
                observer.disconnect();
                held.delete(root);
            };
            const observer = new MutationObserver(drop);
            observer.observe(root, { childList: true, subtree: true });
            held.set(root, { elements, observer, drop });
        }
        return elements;
    };
    // The elements of a root and, as [index, shadow root], its shadow hosts,
    // looked up once.
    const trees = new Map();
    const treeOf = root => {
        let tree = trees.get(root);
        if (!tree) {
            const elements = elementsIn(root);
            const hosts = [];
            for (let i = 0, count = elements.length; i < count; i++) {
                const shadow = elements[i].shadowRoot;
                if (shadow) hosts.push([i, shadow]);
            }
            if (withClosed) {
                for (let i = 0; i < elements.length; i++) {
                    const shadow = closedOf.get(elements[i]);
                    if (shadow) hosts.push([i, shadow]);
                }
                hosts.sort(([a], [b]) => a - b);
            }
            trees.set(root, tree = { elements, hosts });
        }
        return tree;
    };
    const unshadowed = () => !treeOf(document).hosts.length;
    // Every element matching `selector` in the document and its shadow
    // roots, in composed order: a host's shadow matches follow the host.
    const deepAll = selector => {
        // What these stand for depends on where the search starts.
        const relative = /[&\\]|:(scope|host)/i.test(selector) && !unshadowed();
        const out = [];
        const walk = root => {
            const { elements, hosts } = treeOf(root);
            const found = selector === '*' ? elements
                : relative ? elements.filter(el => el.matches(selector)) : root.querySelectorAll(selector);
            const count = found.length;
            let next = 0;
            let at = 0;
            for (const [host, shadow] of hosts) {
                for (; next < count; next++) {
                    while (at <= host && elements[at] !== found[next]) at++;
                    if (at > host) break;
                    out.push(found[next]);
                }
                walk(shadow);
            }
            for (; next < count; next++) out.push(found[next]);
        };
        walk(document);
        return out;
    };
    let everyOne = null;
    const everything = () => everyOne ??= deepAll('*');
    // The document and every shadow root in it, outer ones first.
    const allRoots = () => {
        const roots = [document];
        for (const root of roots) roots.push(...treeOf(root).hosts.map(([, shadow]) => shadow));
        return roots;
    };
    UNSEEN_TEXT;
    SPELLED_IN;
    // One space per whitespace run, NFC, nothing unseen. Most text is printable
    // ASCII with single spaces already, which stays as it is.
    const squash = s => !s || /^[!-~]+(?: [!-~]+)*$/.test(s) ? s || ''
        : s.replace(unseen, '').normalize('NFC').replace(/\s+/g, ' ').trim();
    // Whether what an element shows cannot hold `wanted`, by its `textContent`,
    // which costs far less than `innerText`: that leaves out what is not shown and
    // changes case and spaces, but keeps the order of the letters. Other letters
    // than ASCII, which CSS and Unicode write in more than one way, rule nothing out.
    const lacking = wanted => {
        const letters = squash(wanted).toLowerCase().replace(/ /g, '');
        if (!/^[!-~]+$/.test(letters)) return () => false;
        return content => {
            if (/[^\x00-\x7F]/.test(content)) return false;
            const held = content.toLowerCase();
            let at = -1;
            for (const letter of letters) {
                at = held.indexOf(letter, at + 1);
                if (at < 0) return true;
            }
            return false;
        };
    };
    // `innerText` leaves out what a <slot> shows, the light text of the shadow
    // host, so an element that holds slots is read as it is drawn.
    const slotted = el => el.getRootNode() instanceof ShadowRoot && el.querySelector('slot') !== null;
    const drawn = node => {
        if (node.nodeType === Node.TEXT_NODE) return node.data;
        if (node.nodeType !== Node.ELEMENT_NODE || node.localName === 'style' || node.localName === 'script') return '';
        if (node.localName === 'slot') {
            const assigned = node.assignedNodes({ flatten: true });
            return Array.from(assigned.length ? assigned : node.childNodes, drawn).join('');
        }
        const { display } = getComputedStyle(node);
        if (display !== 'contents' && !node.checkVisibility({ visibilityProperty: true })) return '';
        const text = Array.from((shadowOf(node) || node).childNodes, drawn).join('');
        return node.localName !== 'br' && /^(inline|contents)/.test(display) ? text : ` ${text} `;
    };
    const textOf = el => squash(slotted(el) ? drawn(el) : el.innerText || el.textContent);
    // A host with a role or label and the control in its shadow root that it
    // stands for are one control: the host.
    const withoutInner = found => {
        const all = new Set(found);
        return found.filter(el => {
            for (let host = el.getRootNode().host; host; host = host.getRootNode().host) {
                if (all.has(host)) return false;
            }
            return true;
        });
    };
    const same = (value, needle, exact) => {
        value = squash(value);
        needle = squash(needle);
        return exact ? value === needle : value.toLowerCase().includes(needle.toLowerCase());
    };
    DRAWN_BY;
    // Hidden from assistive technology: aria-hidden, or not rendered.
    // Options of a closed <select> have no box but are still exposed, unless
    // the <select> itself is not rendered: a drop-down that the page draws in
    // its place has options of its own.
    const hidden = el => {
        for (let node = el; node; node = node.parentElement || node.getRootNode().host) {
            if (node.getAttribute?.('aria-hidden') === 'true') return true;
        }
        const shown = el.localName === 'option' || el.localName === 'optgroup' ? el.closest('select') : drawnBy(el);
        return shown !== null && !shown.checkVisibility({ visibilityProperty: true });
    };
    const referencedBy = (el, attribute) => {
        if (!el.hasAttribute(attribute)) return [];
        const ids = (el.getAttribute(attribute) || '').split(/\s+/).filter(Boolean);
        const root = el.getRootNode();
        return ids.map(id => root.getElementById?.(id) || document.getElementById(id)).filter(Boolean);
    };
    const referenced = (el, attribute) => squash(referencedBy(el, attribute).map(textOf).join(' '));
    // Made inert, by itself or by the modal dialog open in front of it: no one
    // can use it, and it is not in the accessibility tree.
    let modals = null;
    const inert = el => {
        modals ??= new Set(deepAll('dialog:modal'));
        for (let node = el; node; node = shownIn(node)) {
            if (node.inert || (node === el && getComputedStyle(node).interactivity === 'inert')) return true;
            // Of two open at once, the one inside the other is in front.
            if (modals.has(node)) return Array.from(modals).some(other => other !== node && node.contains(other));
        }
        return modals.size > 0;
    };
    // The element around `el` on the screen: for the light text of a shadow
    // host, the <slot> that shows it.
    const shownIn = el => {
        const parent = el.parentElement;
        if (!parent) return el.getRootNode().host;
        if (el.assignedSlot) return el.assignedSlot;
        const slots = closedOf.get(parent)?.querySelectorAll('slot') || [];
        return Array.prototype.find.call(slots, slot => slot.assignedNodes().includes(el)) || parent;
    };
    // `el.labels` walks the whole tree scope on first use per element (seconds
    // on a page with thousands of controls), so one pass maps each <label> to
    // its control instead.
    let labelled = null;
    const labelsFor = el => {
        if (!labelled) {
            labelled = new Map();
            for (const label of deepAll('label')) {
                const control = label.control;
                if (!control) continue;
                const list = labelled.get(control);
                if (list) list.push(label);
                else labelled.set(control, [label]);
            }
        }
        return labelled.get(el) || [];
    };
    const labelsOf = el => squash(labelsFor(el).map(textOf).join(' '));
    // The implicit ARIA role (HTML-AAM).
    const implicitRole = el => {
        const tag = el.localName;
        const within = selector => el.parentElement?.closest(selector);
        switch (tag) {
            case 'a': case 'area': return el.hasAttribute('href') ? 'link' : null;
            case 'button': return 'button';
            case 'input': {
                const type = (el.getAttribute('type') || 'text').toLowerCase();
                if (['button', 'submit', 'reset', 'image'].includes(type)) return 'button';
                if (type === 'checkbox' || type === 'radio') return type;
                if (type === 'range') return 'slider';
                if (type === 'number') return 'spinbutton';
                if (!['text', 'search', 'email', 'tel', 'url', 'password', 'date', 'time', 'datetime-local', 'month', 'week'].includes(type)) return null;
                if (el.hasAttribute('list')) return 'combobox';
                return type === 'search' ? 'searchbox' : 'textbox';
            }
            case 'textarea': return 'textbox';
            case 'select': return el.multiple || el.size > 1 ? 'listbox' : 'combobox';
            case 'option': return 'option';
            case 'optgroup': case 'fieldset': case 'details': return 'group';
            case 'h1': case 'h2': case 'h3': case 'h4': case 'h5': case 'h6': return 'heading';
            case 'img': return el.getAttribute('alt') === '' ? 'presentation' : 'img';
            case 'ul': case 'ol': case 'menu': return 'list';
            case 'li': return 'listitem';
            case 'nav': return 'navigation';
            case 'main': return 'main';
            case 'aside': return 'complementary';
            case 'header': return within('article,aside,main,nav,section') ? null : 'banner';
            case 'footer': return within('article,aside,main,nav,section') ? null : 'contentinfo';
            case 'form': return 'form';
            case 'section': return el.hasAttribute('aria-label') || el.hasAttribute('aria-labelledby') ? 'region' : null;
            case 'article': return 'article';
            case 'dialog': return 'dialog';
            case 'table': return 'table';
            case 'thead': case 'tbody': case 'tfoot': return 'rowgroup';
            case 'tr': return 'row';
            case 'td': return 'cell';
            case 'th': return el.getAttribute('scope') === 'row' ? 'rowheader' : 'columnheader';
            case 'p': return 'paragraph';
            case 'progress': return 'progressbar';
            case 'meter': return 'meter';
            case 'hr': return 'separator';
            case 'output': return 'status';
            default: return null;
        }
    };
    // The first explicit token, or the implicit role.
    const roleOf = el => (el.getAttribute('role') || '').trim().split(/\s+/)[0].toLowerCase() || implicitRole(el);
    const fromContent = new Set(['button', 'link', 'heading', 'cell', 'columnheader', 'rowheader', 'gridcell', 'row',
        'option', 'tab', 'menuitem', 'menuitemcheckbox', 'menuitemradio', 'checkbox', 'radio', 'switch', 'treeitem', 'tooltip']);
    // A simplified accessible name: labelledby, aria-label, <label>s, the
    // element's own alternatives, its text for name-from-content roles, title.
    // With `lacks`, from `lacking`, a name that it rules out may read as none.
    const nameOf = (el, role, lacks) => {
        const labelledby = referenced(el, 'aria-labelledby');
        if (labelledby) return labelledby;
        const label = squash(el.getAttribute('aria-label'));
        if (label) return label;
        const labels = labelsOf(el);
        if (labels) return labels;
        const tag = el.localName;
        const type = (el.getAttribute('type') || '').toLowerCase();
        if (tag === 'input' && ['button', 'submit', 'reset'].includes(type)) {
            return squash(el.value) || (type === 'submit' ? 'Submit' : type === 'reset' ? 'Reset' : '');
        }
        if (tag === 'img' || tag === 'area' || (tag === 'input' && type === 'image')) {
            const alt = squash(el.getAttribute('alt'));
            if (alt) return alt;
        }
        const caption = { fieldset: 'legend', table: 'caption', figure: 'figcaption' }[tag];
        if (caption) {
            const child = Array.from(el.children).find(c => c.localName === caption);
            if (child) return textOf(child);
        }
        if (fromContent.has(role)) {
            if (lacks && !el.hasAttribute('title') && !slotted(el) && lacks(el.textContent)) return '';
            const text = textOf(el);
            if (text) return text;
        }
        return squash(el.getAttribute('title')) || (role === 'textbox' || role === 'searchbox' ? squash(el.getAttribute('placeholder')) : '');
    };
    // After a miss: whether the document has loaded, and up to three
    // one-line locators whose text resembles the query's, best first.
    if (pick?.similar) {
        const needle = squash(query.text ?? query.name).toLowerCase();
        const words = needle.split(' ').filter(word => word.length > 2);
        const distance = (a, b) => {
            let row = Array.from({ length: b.length + 1 }, (_, i) => i);
            for (let i = 1; i <= a.length; i++) {
                const next = [i];
                for (let j = 1; j <= b.length; j++) {
                    next[j] = Math.min(row[j] + 1, next[j - 1] + 1, row[j - 1] + (a[i - 1] === b[j - 1] ? 0 : 1));
                }
                row = next;
            }
            return row[b.length];
        };
        const score = name => {
            const value = name.toLowerCase();
            if (value.includes(needle) || needle.includes(value)) return 3;
            if (Math.abs(value.length - needle.length) <= 3
                && distance(value, needle) <= Math.max(1, Math.floor(needle.length / 4))) return 2;
            return words.some(word => value.includes(word)) ? 1 : 0;
        };
        const visible = selector => deepAll(selector).filter(el => !hidden(el));
        let named = [];
        switch (query.kind) {
            case 'placeholder':
                named = visible('[placeholder]').map(el => ['placeholder:', el.getAttribute('placeholder')]);
                break;
            case 'label':
                named = visible('input,textarea,select,button,meter,output,progress,[aria-label],[aria-labelledby]')
                    .map(el => ['label:', labelsOf(el) || squash(el.getAttribute('aria-label')) || referenced(el, 'aria-labelledby')]);
                break;
            case 'role':
                named = visible('*').map(el => [el, roleOf(el)]).filter(([, role]) => role)
                    .map(([el, role]) => [`role:${role}:`, nameOf(el, role), role === query.role.trim().toLowerCase()]);
                break;
            case 'text':
                named = visible('a,button,input[type="submit"],input[type="button"],[role="button"],[onclick],label,h1,h2,h3,h4,h5,h6')
                    .map(el => ['text:', textOf(el) || squash(el.value)]);
                break;
        }
        const ranked = new Map();
        if (needle) {
            for (const [prefix, raw, preferred] of named) {
                const name = squash(raw);
                if (!name || name.length > 80) continue;
                const points = score(name) + (preferred ? 0.5 : 0);
                const locator = prefix + name;
                if (points >= 1 && !(ranked.get(locator) >= points)) ranked.set(locator, points);
            }
        }
        const similar = Array.from(ranked).sort((a, b) => b[1] - a[1]).slice(0, 3).map(([locator]) => locator);
        // A label around the drop-down would look similar for that choice alone.
        const choice = query.kind === 'text' && deepAll('select')
            .some(select => squash(select.textContent).toLowerCase().includes(needle));
        return { loaded: document.readyState === 'complete', similar: choice ? [] : similar, choice };
    }
    // A scoped query keeps the scope's descendants, across shadow roots.
    const inside = el => {
        for (let node = el.parentNode || el.host; node; node = node.parentNode || node.host) {
            if (node === scope) return true;
        }
        return false;
    };
    let wider = null;
    let labelsIn = null;
    let all = (() => {
        switch (query.kind) {
            case 'css': return deepAll(query.selector);
            case 'placeholder': return deepAll('[placeholder]').filter(el => el.getAttribute('placeholder') === query.text);
            case 'role': {
                const role = query.role.trim().toLowerCase();
                const lacks = lacking(query.name);
                const found = everything().filter(el => roleOf(el) === role
                    && (query.name == null || same(nameOf(el, role, lacks), query.name, query.exact)) && !hidden(el));
                wider = () => (EXPOSED_NAMES)(role, query.name, query.exact);
                return query.name == null ? found : withoutInner(found);
            }
            case 'label': {
                const controls = deepAll('input,textarea,select,button,meter,output,progress,[aria-label],[aria-labelledby]')
                    .filter(el => !(el.localName === 'input' && el.type === 'hidden'));
                const lacks = lacking(query.text);
                const rulesOut = labels => !labels.some(slotted) && lacks(labels.map(label => label.textContent).join(' '));
                const letters = s => squash(s).toLowerCase().replace(/\s/g, '');
                const spelled = label => spelledIn(label, letters(query.text), letters).length
                    && same(drawn(label), query.text, query.exact);
                const names = [el => rulesOut(labelsFor(el)) ? '' : labelsOf(el),
                    el => el.getAttribute('aria-label'), el => referenced(el, 'aria-labelledby')];
                const named = el => names.some(read => {
                    const name = squash(read(el));
                    return name && same(name, query.text, query.exact);
                });
                wider = () => {
                    const found = controls.filter(el =>
                        [...labelsFor(el), ...referencedBy(el, 'aria-labelledby')].some(spelled) && !hidden(el));
                    // Pages hide a file input behind its styled label.
                    return found.length || !pick?.file ? found : controls.filter(el => el.type === 'file' && named(el));
                };
                return controls.filter(el => named(el) && !hidden(el));
            }
            case 'text': {
                const text = (TEXT_CANDIDATES)(query.text, query.exact ? 'exact' : 'contains', scope ? inside : undefined);
                ({ wider, labelsIn } = text);
                return text.usual;
            }
            default: throw new Error('Unsupported locator');
        }
    })();
    const scoped = found => scope ? found.filter(inside) : found;
    all = scoped(all);
    // To wait for a text or to search around it, the box around a drawing does,
    // however many of its labels show the text (`pick.whole`). Not to press it.
    if (labelsIn && !(pick?.whole && all.length > (pick.index ?? 0))) all = all.flatMap(labelsIn);
    // A control that no one can use now answers only when no other does.
    let unusable = [];
    if (query.kind === 'role') {
        const usable = all.filter(el => !inert(el));
        if (!usable.length) unusable = all;
        all = usable;
    }
    // Text in any other element or as CSS changes it, and a control by all that
    // its name is made of, answer only when the usual search finds nothing, in no frame and no
    // closed shadow root either. So a miss just says that there is some
    // (`true`), and a second search (`query.wider`) returns it.
    if (wider && !all.length) {
        all = scoped(wider());
        if (query.kind === 'role') all = all.filter(el => !inert(el));
        if (!all.length) all = unusable;
        if (!query.wider) return all.length ? true : null;
    }
    // How the elements or their ancestors move: a list item on its way out
    // still matches beside its replacement. 'running' for an animation that
    // will end, 'possible' for a CSS transition that is set up but not running.
    const motion = found => {
        const seen = new Set();
        const ending = animation => animation.playState === 'running'
            && animation.timeline instanceof DocumentTimeline
            && animation.effect.getComputedTiming().endTime !== Infinity;
        for (let el of found) {
            for (; el && !seen.has(el); el = el.assignedSlot || el.parentElement || el.getRootNode().host) {
                seen.add(el);
                if (el.getAnimations().some(ending)) return 'running';
            }
        }
        return Array.from(seen).some(el => /[1-9]/.test(getComputedStyle(el).transitionDuration)) ? 'possible' : 'none';
    };
    // No pick: every match, or null for none. Otherwise one element or
    // null; without an index, more than one match is ambiguous.
    if (pick === null) return all.length ? all : null;
    if (pick.index === null && all.length > 1) {
        throw new Error(`${AMBIGUOUS} (${all.length} matches, motion ${motion(all)})`);
    }
    return all[pick.index ?? 0] ?? null;
}
