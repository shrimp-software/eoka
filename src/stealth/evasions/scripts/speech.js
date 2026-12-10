// Speech voices for an identity whose platform has them when the host's
// list is empty (a Windows or macOS user agent on a Linux host). The voices
// are fakes of the native interface: no own properties, and the interface's
// getters answer for them. Every call returns a new array of new voice
// objects, as Chrome on Windows does.
if (typeof SpeechSynthesis !== 'undefined' && __EOKA_SPEECH_VOICES__.length > 0) {
    const specs = __EOKA_SPEECH_VOICES__;
    _eoka_answerFor(SpeechSynthesisVoice.prototype, {
        voiceURI: (v) => v.voiceURI,
        name: (v) => v.name,
        lang: (v) => v.lang,
        localService: (v) => v.localService,
        default: (v) => v.default,
    });
    _eoka_patchMethod(SpeechSynthesis.prototype, 'getVoices', (original) => function(...args) {
        const native = _eoka_apply(original, this, args);
        if (native.length > 0) return native;
        const voices = { __proto__: null, length: specs.length };
        for (let i = 0; i < specs.length; i++) {
            voices[i] = _eoka_fake(SpeechSynthesisVoice.prototype, specs[i]);
        }
        return _eoka_array(voices);
    });
}
