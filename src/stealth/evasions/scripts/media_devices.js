// Media devices when the host has none (a container or a headless server).
// Before a page holds a capture permission, Chrome lists at most one device
// of each kind, with empty ids and label, so that is what an empty host
// gets: an InputDeviceInfo per microphone and camera, a MediaDeviceInfo per
// speaker. They are fakes of the native interfaces: no own properties, and
// the interfaces' members answer for them.
if (typeof MediaDevices !== 'undefined' && MediaDevices.prototype.enumerateDevices) {
    const kinds = __EOKA_MEDIA_DEVICE_KINDS__;
    const devices = kinds.map(kind => _eoka_fake(
        kind === 'audiooutput' ? MediaDeviceInfo.prototype : InputDeviceInfo.prototype,
        { kind }));
    _eoka_answerFor(MediaDeviceInfo.prototype, {
        deviceId: () => '',
        kind: (d) => d.kind,
        label: () => '',
        groupId: () => '',
        toJSON: (d) => ({ deviceId: '', kind: d.kind, label: '', groupId: '' }),
    });
    // Without a permission there are no capabilities to report.
    _eoka_answerFor(InputDeviceInfo.prototype, { getCapabilities: () => ({}) });
    const then = Promise.prototype.then;
    // `ondevicechange`'s getter checks the receiver, so a foreign one throws
    // natively (and the replacement turns that into the rejection Chrome
    // gives) before the native promise is made with eoka's frames on its
    // stack.
    const brand = Object.getOwnPropertyDescriptor(MediaDevices.prototype, 'ondevicechange').get;
    _eoka_patchMethod(MediaDevices.prototype, 'enumerateDevices', (original) => function(...args) {
        _eoka_apply(brand, this, []);
        return _eoka_apply(then, _eoka_apply(original, this, args), [
            (list) => list.length > 0 ? list : _eoka_array(devices),
        ]);
    }, true);
}
