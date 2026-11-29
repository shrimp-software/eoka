
// Worker navigator: the page's values (navigator_props.js) for the fields
// WorkerNavigator has, so a Web Worker does not contradict the page.
if (typeof WorkerNavigator !== 'undefined') {
    const _eoka_worker_languages = Object.freeze(__EOKA_LANGUAGES__);
    const workerProps = {
        languages: () => _eoka_worker_languages,
        language: () => '__EOKA_LANGUAGE__',
        platform: () => '__EOKA_PLATFORM__',
    };
    if ('deviceMemory' in WorkerNavigator.prototype) {
        workerProps.deviceMemory = () => __EOKA_MEM__;
    }
    for (const [prop, value] of Object.entries(workerProps)) {
        _eoka_patchGetter(WorkerNavigator.prototype, prop, () => value);
    }
}
