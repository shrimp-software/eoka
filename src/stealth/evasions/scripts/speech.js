// Speech voices for an identity whose platform has them when the host's
// list is empty (a Windows or macOS user agent on a Linux host). The voices
// are fakes of the native interface: no own properties, and the interface's
// getters answer for them. Every call returns a new array of the same
// voices, as Chrome does.
if (typeof SpeechSynthesis !== 'undefined' && __EOKA_SPEECH_VOICES__.length > 0) {
    const voices = __EOKA_SPEECH_VOICES__.map(v => _eoka_fake(SpeechSynthesisVoice.prototype, v));
    _eoka_answerFor(SpeechSynthesisVoice.prototype, {
        voiceURI: (v) => v.voiceURI,
        name: (v) => v.name,
        lang: (v) => v.lang,
        localService: (v) => v.localService,
        default: (v) => v.default,
    });
    _eoka_patchMethod(SpeechSynthesis.prototype, 'getVoices', (original) => function(...args) {
        const native = _eoka_apply(original, this, args);
        return native.length > 0 ? native : _eoka_array(voices);
    });
}
