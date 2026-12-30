// What a text can hold that no reader sees, for a character class: soft hyphens,
// zero-width spaces and joins, and the marks that set the direction of Hebrew or
// Arabic beside other text. Same as `is_unseen` in util.rs.
const UNSEEN = '\\u00AD\\u061C\\u200B\\u200E\\u200F\\u202A-\\u202E\\u2060\\u2066-\\u2069\\uFEFF';
const unseen = new RegExp(`[${UNSEEN}]`, 'g');
