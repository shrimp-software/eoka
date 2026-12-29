// Builds `count` random documents from `seed` and asks both matchers for
// texts taken from them. Returns how much was compared and what differed.
function(seed, count, reference, current) {
    let state = seed;
    const random = () => {
        state = state + 0x6D2B79F5 | 0;
        let t = Math.imul(state ^ state >>> 15, 1 | state);
        t = t + Math.imul(t ^ t >>> 7, 61 | t) ^ t;
        return ((t ^ t >>> 14) >>> 0) / 4294967296;
    };
    const chance = p => random() < p;
    const below = n => Math.floor(random() * n);
    const pick = list => list[below(list.length)];
    const WORDS = ['Save', 'save', 'Sign', 'In', 'Open', '7', 'now', 'Straße', 'STRASSE', 'ﬁn', 'ΟΔΟΣ', 'οδός', 'Ά',
        'İstanbul', 'istanbul', 'ı', 'I', 'é', 'e\u0301', 'e', '\u0301', 'a', '日本', 'ｶﾞ', 'ぁ', '한', '\u1112', '\u1161', '•', 'שלום', 'مرحبا'];
    const GAPS = ['', '', ' ', '  ', '\n', '\t', '\u00a0', '\u200b', '\u00ad', '\ufeff', '\u2060', '\u200d', '\u200e', '\u200f', '\u2067', '\u2069', '\u3000', ' \n '];
    const text = () => Array.from({ length: 1 + below(3) }, () => pick(WORDS) + pick(GAPS)).join('');
    const STYLES = ['display:none', 'display:contents', 'display:inline-block', 'display:flex', 'display:block', 'display:inline',
        'display:table-cell', 'visibility:hidden', 'visibility:visible', 'visibility:collapse', 'text-transform:uppercase',
        'text-transform:lowercase', 'text-transform:capitalize', 'text-transform:full-width', 'text-transform:full-size-kana',
        '-webkit-text-security:disc', 'white-space:pre', 'white-space:pre-line', 'float:left', 'position:absolute', 'opacity:0',
        'content-visibility:hidden', 'content-visibility:auto', 'font-size:0', 'width:0;overflow:hidden', 'direction:rtl'];
    // The matcher's wider search reads the page's own letters first, so it is
    // compared only where no style draws others, and where `innerText` does not
    // depend on what was laid out before.
    const PLAIN_STYLES = STYLES.filter(style => !/^(text-transform|-webkit-text-security|content-visibility)/.test(style));
    let plain = true;
    const closed = [];
    let budget = 0;
    const make = (tag, ns) => ns ? document.createElementNS(ns, tag) : document.createElement(tag);
    const dress = el => {
        if (chance(0.45)) el.setAttribute('style', pick(plain ? PLAIN_STYLES : STYLES));
        if (chance(0.06)) el.setAttribute('onclick', '');
        if (chance(0.06)) el.setAttribute('role', 'button');
        if (chance(0.03)) el.hidden = true;
        if (chance(0.06)) el.lang = pick(['tr', 'el', 'lt', 'nl', 'de', 'ja']);
        return el;
    };
    const fill = (el, depth, most = 4) => {
        for (let n = below(most) + (depth > 0 ? 1 : 0); n > 0 && budget > 0; n--) {
            budget--;
            el.append(depth <= 0 || chance(0.45) ? text() : node(depth - 1));
        }
        return el;
    };
    const SVG = 'http://www.w3.org/2000/svg';
    const SPECIAL = {
        table: depth => {
            const table = dress(make('table'));
            for (let i = 0; i < 2; i++) {
                const row = dress(make('tr'));
                row.append(fill(dress(make('td')), depth, 2), fill(dress(make('th')), depth, 2));
                table.append(row);
            }
            return table;
        },
        select: () => {
            const select = dress(make('select'));
            if (chance(0.5)) select.size = 3;
            else if (chance(0.3)) select.multiple = true;
            for (let i = 0; i < 2 + below(2); i++) select.append(new Option(text(), i, false, chance(0.3)));
            return select;
        },
        datalist: () => {
            const list = make('datalist');
            list.append(new Option(text()));
            return list;
        },
        input: () => {
            const input = dress(make('input'));
            input.type = pick(['submit', 'button', 'text']);
            input.value = text();
            return input;
        },
        button: depth => {
            const button = dress(make('button'));
            if (chance(0.3)) button.value = text();
            return chance(0.2) ? button : fill(button, depth);
        },
        textarea: () => {
            const area = dress(make('textarea'));
            area.textContent = text();
            return area;
        },
        svg: depth => {
            const svg = make('svg', SVG);
            if (chance(0.4)) svg.setAttribute('role', 'button');
            const title = make('title', SVG);
            title.textContent = text();
            const label = make('text', SVG);
            label.textContent = text();
            if (chance(0.3)) label.setAttribute('onclick', '');
            const foreign = make('foreignObject', SVG);
            foreign.setAttribute('width', 50);
            foreign.setAttribute('height', 50);
            svg.append(title, label, fill(foreign, depth));
            return svg;
        },
        // A drawing with several labels, some of them drawn twice.
        chart: () => {
            const box = dress(make(pick(['div', 'div', 'span', 'section', 'x-item'])));
            const svg = make('svg', SVG);
            if (chance(0.2)) svg.style.pointerEvents = 'none';
            for (let i = 1 + below(4); i > 0; i--) {
                const label = dress(make('text', SVG));
                label.setAttribute('x', 10 * below(20));
                label.setAttribute('y', 10 * below(12));
                label.append(text());
                if (chance(0.3)) {
                    const part = dress(make('tspan', SVG));
                    part.append(text());
                    label.append(part);
                }
                svg.append(label);
                if (chance(0.2)) svg.append(label.cloneNode(true));
                if (chance(0.1)) label.style.pointerEvents = 'auto';
            }
            box.append(svg);
            if (chance(0.2)) box.append(node(0));
            return box;
        },
        details: depth => {
            const details = dress(make('details'));
            details.open = chance(0.5);
            details.append(fill(make('summary'), depth, 2));
            return fill(details, depth);
        },
        shadow: depth => {
            const host = dress(make(pick(['div', 'span', 'x-host'])));
            const mode = pick(['open', 'closed']);
            const root = host.attachShadow({ mode });
            if (mode === 'closed') closed.push(root);
            const inside = chance(0.6) ? root.appendChild(dress(make(pick(['div', 'button'])))) : root;
            fill(inside, depth, 3);
            if (chance(0.6)) inside.append(fill(make('slot'), 0, 2));
            return fill(host, depth);
        },
        // A list of custom elements or articles, whose items may have parts of their own.
        items: depth => {
            const list = dress(make(pick(['div', 'x-list', 'section'])));
            const [kind, other] = pick([['x-item', 'x-title'], ['x-item', 'x-title'], ['article', 'section']]);
            const part = tag => {
                const el = dress(make(tag));
                if (chance(0.15)) el.style.pointerEvents = 'none';
                el.append(text());
                return el;
            };
            for (let i = 0; i < 1 + below(4); i++) {
                const item = part(chance(0.85) ? kind : other);
                if (chance(0.5)) item.replaceChildren(part('x-icon'), part(pick(['x-icon', 'x-label'])));
                if (chance(0.1)) item.append(node(depth - 1));
                list.append(item);
            }
            return list;
        },
        // A spinner or an icon beside content that is not shown.
        loading: depth => {
            const box = make(pick(['div', 'div', 'span', 'section', 'x-item']));
            if (chance(0.2)) box.style.cursor = 'pointer';
            const late = fill(make('div'), depth);
            late.style.cssText = pick(['display:none', 'visibility:hidden']);
            box.append(make('i'), late);
            if (chance(0.3)) box.append(SPECIAL.svg(0));
            return box;
        },
        generated: depth => {
            const el = fill(make(pick(['span', 'button'])), depth);
            el.className = 'generated';
            return el;
        },
    };
    const PLAIN = ['div', 'div', 'span', 'span', 'p', 'a', 'b', 'em', 'h2', 'li', 'label', 'section', 'pre', 'time', 'br', 'wbr', 'x-plain'];
    const node = depth => {
        const kind = pick([...PLAIN, ...Object.keys(SPECIAL), 'items', 'items', 'loading']);
        if (SPECIAL[kind]) return SPECIAL[kind](depth);
        return kind === 'br' || kind === 'wbr' ? make(kind) : fill(dress(make(kind)), depth);
    };
    // A word that something unseen splits, as a <textarea> between its letters,
    // is one that the wider search takes for absent.
    const split = wanted => {
        const source = document.documentElement.textContent.normalize('NFC').toLowerCase();
        return !wanted.normalize('NFC').toLowerCase().split(/\s+/).every(word => source.includes(word));
    };
    const everything = root => Array.from(root.querySelectorAll('*'))
        .flatMap(el => el.shadowRoot ? [el, ...everything(el.shadowRoot)] : [el]);

    // Texts drawn in letters that CSS changes, which are found by the page's own.
    const UNREAD = 'head,script,style,noscript,template,title,select,datalist,textarea';
    // (`innerText` is empty where a shadow root around the element shows it nowhere.)
    const respelled = all => all.filter(el => el.checkVisibility({ visibilityProperty: true }) && el.innerText && !shadowIn(el)
        && getComputedStyle(el).textTransform !== 'none' && !el.closest(UNREAD))
        .flatMap(el => Array.from(el.childNodes)).filter(node => node.nodeType === Node.TEXT_NODE);
    const shadowIn = el => el.shadowRoot || closed.some(root => root.host === el);
    const plainly = s => s.replace(/[\u00AD\u061C\u200B\u200E\u200F\u202A-\u202E\u2060\u2066-\u2069\uFEFF]/g, '').normalize('NFC')
        .replace(/\s+/g, ' ').trim().toLowerCase();

    const result = { respelled: 0, queries: 0, matched: 0, wider: 0, items: 0, labels: 0, different: [] };
    document.head.innerHTML = '<style>.generated::before{content:"Save "}</style>';
    for (let round = 0; round < count; round++) {
        closed.length = 0;
        plain = chance(0.5);
        budget = 5 + below(40);
        document.body.replaceChildren();
        let at = document.body;
        for (let i = below(5); i > 0; i--) {
            at = at.appendChild(dress(make(pick(['div', 'section', 'span']))));
            if (chance(0.4)) at.append(text());
        }
        fill(at, 4, 8);
        const texts = new Set(['absent', 'save']);
        const elements = [document, ...closed].flatMap(everything);
        for (let i = 0; i < 8 && elements.length; i++) {
            const el = pick(elements);
            for (const source of [el.innerText, el.textContent, el.value]) {
                const letters = Array.from(String(source || ''));
                const from = below(letters.length);
                const part = letters.slice(from, from + 1 + below(12)).join('');
                texts.add(letters.slice(0, 60).join('')).add(pick([part, part.toUpperCase(), part.toLowerCase()]));
            }
        }
        // An accent at the start of a text joins the letter before it, in another.
        const accented = elements.flatMap(el => Array.from(el.childNodes)).some(node =>
            node.nodeType === Node.TEXT_NODE && /^\p{M}/u.test(plainly(node.data)));
        const changed = accented ? [] : respelled(elements);
        for (let i = 0; i < 2 && changed.length; i++) texts.add(pick(changed).data);
        for (const wanted of texts) {
            if (!wanted.trim()) continue;
            if (plainly(wanted)) {
                const missed = changed.filter(node => plainly(node.data).includes(plainly(wanted)));
                const query = { kind: 'text', text: wanted, exact: false };
                if (missed.length) result.respelled++;
                if (missed.length && !current(query, null, null, ...closed)) {
                    result.different.push({ round, query, missed: missed.map(node => node.data), body: document.body.outerHTML });
                }
            }
            for (const exact of [true, false]) {
                for (const roots of closed.length ? [[], closed] : [[]]) {
                    const query = { kind: 'text', text: wanted, exact };
                    // `true`: only the wider search finds something.
                    const [[want, wantWider], [got, gotWider]] = [reference, current].map(match => {
                        const usual = match(query, null, null, ...roots);
                        return usual === true ? [match({ ...query, wider: true }, null, null, ...roots), true] : [usual || [], false];
                    });
                    result.queries++;
                    if (want.length) result[wantWider ? 'wider' : 'matched']++;
                    if (!wantWider && want.some(el => el.localName.startsWith('x-') && !el.matches('[onclick],[role="button"]'))) result.items++;
                    if (!wantWider && want.some(el => el.localName === 'text')) result.labels++;
                    if ((wantWider || gotWider) && !plain) continue;
                    if (wantWider && !gotWider && split(wanted)) continue;
                    if (wantWider !== gotWider) result.different.push({ round, query, wantWider, gotWider, want: want.map(el => el.outerHTML), got: got.map(el => el.outerHTML), body: document.body.outerHTML });
                    if (want.length !== got.length || want.some((el, i) => el !== got[i])) {
                        result.different.push({ round, query, want: want.map(el => el.outerHTML), got: got.map(el => el.outerHTML), body: document.body.outerHTML });
                    }
                }
            }
        }
    }
    result.different = result.different.sort((a, b) => a.body.length - b.body.length).slice(0, 2);
    return result;
}
