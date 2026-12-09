// Keep schema-v1 pages from before BS-07 on their network-only feed until the
// Worker acknowledges the generic renderer. Local APIs always expose all metrics.
export function relayTelemetry(messages, supported) {
  if (supported) return messages;
  return messages.flatMap((payload) => {
    if (payload.type === 'update' && payload.message.type === 'telemetry') return [];
    if (payload.type !== 'state' || !payload.state.model) return [payload];
    const { telemetry: omitted, ...state } = payload.state;
    const telemetry = Object.fromEntries(Object.entries(state.model.telemetry).map(([runner, sources]) => [runner,
      Object.fromEntries(Object.entries(sources).filter(([, series]) => Object.hasOwn(series.definitions, 'receiveRate') && Object.hasOwn(series.definitions, 'sendRate'))) ]));
    return [{ ...payload, state: { ...state, model: { ...state.model, telemetry } } }];
  });
}
