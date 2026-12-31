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
