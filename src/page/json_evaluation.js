async (expression, maximumBytes) => {
    const value = await (0, eval)(expression);
    class NotJson extends Error {}
    const ancestors = new WeakSet();
    const normalize = (value, nested) => {
        if (value === null || typeof value === "string" || typeof value === "boolean") return value;
        if (typeof value === "number") {
            if (!Number.isFinite(value) || (Number.isInteger(value) && !Number.isSafeInteger(value))) {
                throw new NotJson("the result contains a non-finite or unsafe number");
            }
            return value;
        }
        if (typeof value !== "object") throw new NotJson(`the result ${nested ? "contains" : "is"} ${value === undefined ? "undefined" : `a ${typeof value}`}`);
        const prototype = Object.getPrototypeOf(value);
        if (!Array.isArray(value) && prototype !== Object.prototype && prototype !== null) {
            throw new NotJson("the result contains a non-JSON object");
        }
        if (Object.getOwnPropertySymbols(value).length !== 0) {
            throw new NotJson("the result contains symbol keys");
        }
        if (ancestors.has(value)) throw new NotJson("the result contains a cycle");
        ancestors.add(value);
        const normalized = Array.isArray(value) ? [] : Object.create(null);
        if (Array.isArray(value)) {
            for (let index = 0; index < value.length; index++) {
                if (!Object.hasOwn(value, index)) throw new NotJson("the result contains an array hole");
                normalized.push(normalize(value[index], true));
            }
        } else {
            for (const key of Object.keys(value)) normalized[key] = normalize(value[key], true);
        }
        ancestors.delete(value);
        return normalized;
    };
    let normalized;
    try {
        normalized = normalize(value, false);
    } catch (error) {
        if (error instanceof NotJson) return {kind: "not_json", reason: error.message};
        throw error;
    }
    const serialized = JSON.stringify(normalized);
    if (serialized.length > maximumBytes || new TextEncoder().encode(serialized).byteLength > maximumBytes) {
        return {kind: "too_large"};
    }
    return {kind: "value", value: normalized};
}
