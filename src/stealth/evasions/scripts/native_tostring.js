
// Shared prelude. Everything the patches call while a page runs is cached
// here, before any page script: a page may replace `Reflect.apply`,
// `Function.prototype.apply`, `WeakMap.prototype.get` and the like to watch
// for callers, and a cached original never reaches its replacement.
//
// Chrome runs a popup's first document's init scripts twice in one window
// (the popup's initial document, then its synchronous about:blank commit),
// and a second run would stack another replacement over every patch. A realm
// this script already ran in answers the seal through its toString; the seal
// is random per process, so no page can ask. Everywhere else the native
// toString throws for an undefined receiver.
try {
    if (Reflect.apply(Function.prototype.toString, undefined, ['__EOKA_SEAL__']) === '__EOKA_SEAL__') return;
} catch (_) {}
const _eoka_apply = Reflect.apply;
const _eoka_getOwn = Object.getOwnPropertyDescriptor;
const _eoka_define = Object.defineProperty;
const _eoka_getProto = Object.getPrototypeOf;
const _eoka_create = Object.create;
const _eoka_setProto = Reflect.setPrototypeOf;
const _eoka_imul = Math.imul;
const _eoka_hasOwn = Object.prototype.hasOwnProperty;
const _eoka_weakGet = WeakMap.prototype.get;
const _eoka_weakHas = WeakMap.prototype.has;
const _eoka_weakSet = WeakMap.prototype.set;
const _eoka_mapGet = (map, key) => _eoka_apply(_eoka_weakGet, map, [key]);
const _eoka_mapHas = (map, key) => _eoka_apply(_eoka_weakHas, map, [key]);
const _eoka_mapSet = (map, key, value) => _eoka_apply(_eoka_weakSet, map, [key, value]);
// A fresh array holding `items`, built without touching `Array.prototype`.
const _eoka_array = (items) => {
    const out = [];
    for (let i = 0; i < items.length; i++) {
        _eoka_define(out, i, { __proto__: null, value: items[i], writable: true, enumerable: true, configurable: true });
    }
    return out;
};

// Error stacks. A native that throws when called through a replacement
// captures the replacement's frames too: `get.call({})` on a patched getter
// would list `at Object.apply (<anonymous>:80:21)` where Chrome lists only the
// caller. `_eoka_guard` runs a replacement so that a thrown error's stack is
// formatted without eoka's frames, through the page's own
// `Error.prepareStackTrace` if it set one, and with the page's
// `Error.stackTraceLimit` counted in the page's frames only.
const _eoka_Error = Error;
const _eoka_errorToString = Error.prototype.toString;
// eoka's frames are the ones in this script, named by its `sourceURL`:
// `getFunction` can't tell, since V8 hides the function of every frame below
// a strict one, and natives such as `Function.prototype.toString` are strict.
const [_eoka_siteScript, _eoka_siteToString, _eoka_ownScript] = (() => {
    const previous = _eoka_getOwn(_eoka_Error, 'prepareStackTrace');
    _eoka_Error.prepareStackTrace = (_, sites) => sites;
    const sites = new _eoka_Error().stack;
    if (previous) _eoka_define(_eoka_Error, 'prepareStackTrace', previous);
    else delete _eoka_Error.prepareStackTrace;
    const site = _eoka_getProto(sites[0]);
    return [site.getScriptNameOrSourceURL, site.toString, _eoka_apply(site.getScriptNameOrSourceURL, sites[0], [])];
})();
// At most this many eoka frames sit between the page and the native.
const _eoka_ownDepth = 8;
const _eoka_scrub = (error, limit) => {
    // Without its own script name eoka can't tell its frames from the page's.
    if (typeof _eoka_ownScript !== 'string' || _eoka_ownScript === '') return;
    if (error === null || (typeof error !== 'object' && typeof error !== 'function')) return;
    const stack = _eoka_getOwn(error, 'stack');
    if (!stack || typeof stack.get !== 'function') return;
    const previous = _eoka_getOwn(_eoka_Error, 'prepareStackTrace');
    if (previous && !previous.configurable) return;
    const format = previous && (previous.get ? _eoka_apply(previous.get, _eoka_Error, []) : previous.value);
    _eoka_define(_eoka_Error, 'prepareStackTrace', {
        __proto__: null,
        writable: true,
        configurable: true,
        value: (err, sites) => {
            const kept = [];
            for (let i = 0; i < sites.length && kept.length < limit; i++) {
                if (_eoka_apply(_eoka_siteScript, sites[i], []) !== _eoka_ownScript) {
                    _eoka_define(kept, kept.length, { __proto__: null, value: sites[i], writable: true, enumerable: true, configurable: true });
                }
            }
            if (typeof format === 'function') return _eoka_apply(format, _eoka_Error, [err, kept]);
            let text;
            try { text = _eoka_apply(_eoka_errorToString, err, []); } catch (_) { text = '<error>'; }
            for (let i = 0; i < kept.length; i++) text += '\n    at ' + _eoka_apply(_eoka_siteToString, kept[i], []);
            return text;
        },
    });
    try { error.stack; } catch (_) {}
    if (previous) _eoka_define(_eoka_Error, 'prepareStackTrace', previous);
    else delete _eoka_Error.prepareStackTrace;
};
const _eoka_guard = (call, target, receiver, args) => {
    const limit = _eoka_getOwn(_eoka_Error, 'stackTraceLimit');
    const raise = limit !== undefined && limit.writable && typeof limit.value === 'number';
    if (raise) _eoka_Error.stackTraceLimit = limit.value + _eoka_ownDepth;
    let result;
    try {
        result = call(target, receiver, args);
    } catch (error) {
        if (raise) _eoka_Error.stackTraceLimit = limit.value;
        _eoka_scrub(error, raise ? limit.value : Infinity);
        throw error;
    }
    if (raise) _eoka_Error.stackTraceLimit = limit.value;
    return result;
};

// Function.prototype.toString. Each replacement maps to the native name it
// prints.
const _eoka_spoofed = new WeakMap();
// Each replacement proxy and the native function it replaces.
const _eoka_originals = new WeakMap();
const _eoka_origToString = Function.prototype.toString;
// Every replacement is a Proxy over the native function it replaces. Another
// realm's native toString (a page's fresh iframe, where this script has not
// run) prints any Proxy as `function () { [native code] }`, where a plain
// replacement would print its own source. `name`, `length`, the missing
// `prototype` and non-constructibility all come from the native target. The
// proxy forwards everything except calls and `setPrototypeOf`: a real
// function refuses a prototype chain that leads back to itself, which a Proxy
// would accept, so the trap refuses it too. `call(target, receiver, args)` is
// the implementation; it runs under `_eoka_guard`. With `rejects` (a method
// that returns a promise) a thrown error becomes a rejection, as in Chrome.
const _eoka_reject = Promise.reject.bind(Promise);
const _eoka_proxy = (original, call, rejects) => {
    const apply = rejects
        ? (target, receiver, args) => {
            try { return _eoka_guard(call, target, receiver, args); }
            catch (error) { return _eoka_reject(error); }
        }
        : (target, receiver, args) => _eoka_guard(call, target, receiver, args);
    const proxy = new Proxy(original, {
        apply,
        setPrototypeOf(target, proto) {
            for (let p = proto; p !== null; p = _eoka_getProto(p)) {
                if (p === proxy) return false;
            }
            return _eoka_setProto(target, proto);
        },
    });
    _eoka_mapSet(_eoka_originals, proxy, original);
    _eoka_mapSet(_eoka_spoofed, proxy, original.name);
    return proxy;
};

let _eoka_delegating = false;
const _eoka_toString = _eoka_proxy(_eoka_origToString, (target, receiver, args) => {
    if (receiver === undefined && args[0] === '__EOKA_SEAL__') return '__EOKA_SEAL__';
    if (typeof receiver === 'function' && _eoka_mapHas(_eoka_spoofed, receiver)) {
        const name = _eoka_mapGet(_eoka_spoofed, receiver);
        return name ? 'function ' + name + '() { [native code] }'
                    : 'function () { [native code] }';
    }
    // A replacement from another realm of this page (a same-origin frame's
    // getter read from here, or the reverse). Each realm knows only its own
    // replacements, and a native toString prints a foreign Proxy without its
    // name. The receiver's realm's toString, found through its prototype
    // (the target's), knows it. Only an eoka toString seen from here prints
    // as an anonymous native; a page's own replacement is never called.
    // Should this script ever run twice in one realm anyway, each toString
    // would call the next: delegate only once per call.
    if (typeof receiver === 'function' && !_eoka_delegating) {
        const proto = _eoka_getProto(receiver);
        const desc = proto && _eoka_getOwn(proto, 'toString');
        const other = desc && desc.value;
        if (typeof other === 'function' && other !== _eoka_toString
            && _eoka_apply(target, other, []) === 'function () { [native code] }') {
            _eoka_delegating = true;
            try {
                return _eoka_apply(other, receiver, args);
            } finally {
                _eoka_delegating = false;
            }
        }
    }
    // A non-function receiver throws. V8 names the throwing frame after the
    // receiver's constructor, found along its prototype chain but never
    // past a Proxy, so `Object.create(replacement).toString()` would report
    // `Object.toString` where Chrome reports `Function.toString`. Throw
    // against the native function the replacement stands for instead.
    if (receiver !== null && typeof receiver === 'object') {
        const original = _eoka_mapGet(_eoka_originals, _eoka_getProto(receiver));
        if (original && !_eoka_apply(_eoka_hasOwn, receiver, [Symbol.toStringTag])) {
            return _eoka_apply(target, _eoka_create(original), args);
        }
    }
    return _eoka_apply(target, receiver, args);
});
Object.defineProperty(Function.prototype, 'toString', {
    ...Object.getOwnPropertyDescriptor(Function.prototype, 'toString'),
    value: _eoka_toString,
});

// Shared patch helpers. Every override replaces the property where the browser
// defines it (normally the interface prototype, never the instance), copies the
// native descriptor flags and keeps the native receiver checks by calling the
// original with the receiver. `make(original)` returns the implementation.
const _eoka_patchMethod = (target, name, make, rejects) => {
    const desc = _eoka_getOwn(target, name);
    if (!desc || typeof desc.value !== 'function') return false;
    const impl = make(desc.value);
    const fn = _eoka_proxy(desc.value, (_, receiver, args) => _eoka_apply(impl, receiver, args), rejects);
    _eoka_define(target, name, { ...desc, value: fn });
    return true;
};
// Replaces an existing getter. The native getter runs first, so a foreign
// receiver still throws natively; then `make(original)` supplies the value.
const _eoka_patchGetter = (target, name, make) => {
    const desc = _eoka_getOwn(target, name);
    if (!desc || typeof desc.get !== 'function') return false;
    const impl = make(desc.get);
    const get = _eoka_proxy(desc.get, (native, receiver) => {
        _eoka_apply(native, receiver, []);
        return _eoka_apply(impl, receiver, []);
    });
    _eoka_define(target, name, { ...desc, get });
    return true;
};

// Objects of a native interface that the browser itself did not create (a
// voice, a media device). They have no own properties: their values live in
// `_eoka_fakes`, and `_eoka_answerFor` makes the interface's own getters and
// methods answer for them while every other receiver reaches the native.
const _eoka_fakes = new WeakMap();
const _eoka_fake = (proto, values) => {
    const object = _eoka_create(proto);
    _eoka_mapSet(_eoka_fakes, object, values);
    return object;
};
// `members` maps a member of `proto` to `(values) => result` for fakes.
const _eoka_answerFor = (proto, members) => {
    for (const name of Object.keys(members)) {
        const desc = _eoka_getOwn(proto, name);
        if (!desc) continue;
        const native = desc.get || desc.value;
        if (typeof native !== 'function') continue;
        const answer = members[name];
        const fn = _eoka_proxy(native, (target, receiver, args) => {
            const values = (receiver !== null && typeof receiver === 'object') ? _eoka_mapGet(_eoka_fakes, receiver) : undefined;
            return values ? answer(values) : _eoka_apply(target, receiver, args);
        });
        _eoka_define(proto, name, desc.get ? { ...desc, get: fn } : { ...desc, value: fn });
    }
};

// Deterministic noise for pixel (x, y): one bit, the same however the
// canvas is read. Streams are seeded from Rust.
const _eoka_noiseBit = (seed, x, y) => {
    let h = _eoka_imul((seed ^ _eoka_imul(x, 0x27d4eb2d)) >>> 0, 0x165667b1) ^ _eoka_imul(y, 0x9e3779b1);
    h = _eoka_imul(h ^ (h >>> 15), 0x85ebca6b);
    h = _eoka_imul(h ^ (h >>> 13), 0xc2b2ae35);
    return (h ^ (h >>> 16)) & 1;
};
// One step of the deterministic noise PRNG (LCG) for audio buffers.
const _eoka_lcg = (s) => (_eoka_imul(s >>> 0, 1664525) + 1013904223) >>> 0;
