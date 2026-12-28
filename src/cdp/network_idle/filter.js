// Runs in a hidden page of the browser, never in a page of the user's. Watches
// `target` like the monitor's own session would, and passes on every event but
// the messages its sockets and event streams carry. Closes itself, as `own`,
// once eoka has not asked for anything for `patience` ms: Chrome cannot tell when
// a connection is dead that nobody closed.
async (target, setup, own, patience) => {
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
  let abandoned;
  const heard = () => {
    clearTimeout(abandoned);
    abandoned = setTimeout(call, patience, "Target.closeTarget", { targetId: own });
  };
  heard();
  // The browser answers after the events it has already sent.
  self.caughtUp = () => {
    heard();
    return call("Target.getTargets", { filter: [{ exclude: true }] }).then(() => true);
  };
  const { sessionId } = await call("Target.attachToTarget", { targetId: target, flatten: true });
  await Promise.all(setup.map(([method, params]) => call(method, params, sessionId)));
  return true;
}
