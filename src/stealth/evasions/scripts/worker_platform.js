// Pages get the claimed platform from `Emulation.setUserAgentOverride`, but
// workers (dedicated, shared and service) keep the host's, so a claimed
// platform other than the host's is patched there; null leaves it native.
if (typeof WorkerNavigator !== 'undefined' && __EOKA_WORKER_PLATFORM__ !== null) {
    const platform = __EOKA_WORKER_PLATFORM__;
    _eoka_patchGetter(WorkerNavigator.prototype, 'platform', () => () => platform);
}
