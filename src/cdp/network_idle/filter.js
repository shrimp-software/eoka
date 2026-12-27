// Runs in a hidden page of the browser, never in a page of the user's. Watches
// `target` like the monitor's own session would, and passes on every event but
// the messages its sockets and event streams carry.
async (target, setup) => {
  const payload =
    /^\{"method":"Network\.(?:webSocketFrameReceived|webSocketFrameSent|eventSourceMessageReceived)"/;
  const waiting = new Map();
  let last = 0;
  while (!self.eokaBrowser) await new Promise((resolve) => setTimeout(resolve, 10));
  const call = (method, params, sessionId) =>
    new Promise((resolve, reject) => {
      waiting.set(++last, { resolve, reject });
      eokaBrowser.send(JSON.stringify({ id: last, method, params, sessionId }));
    });
  eokaBrowser.onmessage = (message) => {
    if (payload.test(message)) return;
    const { id, result, error } = JSON.parse(message);
    if (id === undefined) return eokaEvent(message);
    const { resolve, reject } = waiting.get(id);
    waiting.delete(id);
    if (error) reject(new Error(error.message));
    else resolve(result);
  };
  // The browser answers after the events it has already sent.
  self.caughtUp = () => call("Target.getTargets", { filter: [{ exclude: true }] }).then(() => true);
  const { sessionId } = await call("Target.attachToTarget", { targetId: target, flatten: true });
  await Promise.all(setup.map(([method, params]) => call(method, params, sessionId)));
  return true;
}
