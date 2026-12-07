
const _eoka_spoofed = new WeakMap();
// Each replacement proxy and the native function it replaces.
const _eoka_originals = new WeakMap();
const _eoka_origToString = Function.prototype.toString;
const _eoka_mark = (fn, name) => {
    if (typeof fn === 'function') {
        _eoka_spoofed.set(fn, name || fn.name || '');
    }
    return fn;
};
// Every replacement is a Proxy over the native function it replaces. Another
// realm's native toString (a page's fresh iframe, where this script has not
// run) prints any Proxy as `function () { [native code] }`, where a plain
// replacement would print its own source. `name`, `length`, the missing
// `prototype` and non-constructibility all come from the native target. The
// proxy forwards everything except calls and `setPrototypeOf`: a real
// function refuses a prototype chain that leads back to itself, which a Proxy
// would accept, so the trap refuses it too. `call(target, receiver, args)` is
// the implementation.
const _eoka_proxy = (original, call) => {
    const proxy = new Proxy(original, {
        apply: call,
        setPrototypeOf(target, proto) {
            for (let p = proto; p !== null; p = Object.getPrototypeOf(p)) {
                if (p === proxy) return false;
            }
            return Reflect.setPrototypeOf(target, proto);
        },
    });
    _eoka_originals.set(proxy, original);
    return _eoka_mark(proxy, original.name);
};

const _eoka_toString = _eoka_proxy(_eoka_origToString, (target, receiver, args) => {
    if (typeof receiver === 'function' && _eoka_spoofed.has(receiver)) {
        const name = _eoka_spoofed.get(receiver);
        return name ? 'function ' + name + '() { [native code] }'
                    : 'function () { [native code] }';
    }
    // A non-function receiver throws. V8 names the throwing frame after the
    // receiver's constructor, found along its prototype chain but never
    // past a Proxy, so `Object.create(replacement).toString()` would report
    // `Object.toString` where Chrome reports `Function.toString`. Throw
    // against the native function the replacement stands for instead.
    if (receiver !== null && typeof receiver === 'object') {
        const original = _eoka_originals.get(Reflect.getPrototypeOf(receiver));
        if (original && !Object.prototype.hasOwnProperty.call(receiver, Symbol.toStringTag)) {
            return Reflect.apply(target, Object.create(original), args);
        }
    }
    return Reflect.apply(target, receiver, args);
});
Object.defineProperty(Function.prototype, 'toString', {
    ...Object.getOwnPropertyDescriptor(Function.prototype, 'toString'),
    value: _eoka_toString,
});

// Shared patch helpers. Every override replaces the property where the browser
// defines it (normally the interface prototype, never the instance), copies the
// native descriptor flags and keeps the native receiver checks by calling the
// original with the receiver. `make(original)` returns the implementation.
const _eoka_patchMethod = (target, name, make) => {
    const desc = Object.getOwnPropertyDescriptor(target, name);
    if (!desc || typeof desc.value !== 'function') return false;
    const impl = make(desc.value);
    const fn = _eoka_proxy(desc.value, (_, receiver, args) => impl.apply(receiver, args));
    Object.defineProperty(target, name, { ...desc, value: fn });
    return true;
};
const _eoka_patchGetter = (target, name, make) => {
    const desc = Object.getOwnPropertyDescriptor(target, name);
    const original = desc && desc.get;
    const impl = make(original);
    // Run the native getter first so a foreign receiver still throws natively.
    // A member the interface lacks gets a getter-syntax function: no
    // `prototype`, not constructible, `toString()` reports native code.
    const get = original
        ? _eoka_proxy(original, (native, receiver) => {
            Reflect.apply(native, receiver, []);
            return impl.call(receiver);
        })
        : _eoka_mark(Object.getOwnPropertyDescriptor({ get [name]() {
            return impl.call(this);
        } }, name).get, 'get ' + name);
    Object.defineProperty(target, name, {
        get,
        set: desc ? desc.set : undefined,
        enumerable: desc ? desc.enumerable : true,
        configurable: desc ? desc.configurable : true
    });
};

// An object of a native interface carrying read-only enumerable `fields`.
const _eoka_instance = (proto, fields) => {
    const object = Object.create(proto);
    for (const [key, value] of Object.entries(fields)) {
        Object.defineProperty(object, key, { value, enumerable: true });
    }
    return object;
};

// One step of the deterministic noise PRNG (LCG); streams are seeded from Rust.
const _eoka_lcg = (s) => (Math.imul(s >>> 0, 1664525) + 1013904223) >>> 0;
