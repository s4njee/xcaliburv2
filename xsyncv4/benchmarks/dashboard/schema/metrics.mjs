// Metric identifiers describe quantities, independent of a harness's file format.
export const METRICS = {
  duration: ['Elapsed time', 's', false], settledDuration: ['Time to durable', 's', false], flushDuration: ['Flush time', 's', false],
  clientCpu: ['Client CPU', 'CPU s', false], peerCpu: ['Peer CPU', 'CPU s', false],
  clientMemory: ['Client peak memory', 'MiB', false], peerMemory: ['Peer peak memory', 'MiB', false],
  bytes: ['Corpus size', 'bytes', null], files: ['File count', 'files', null],
  throughput: ['Corpus rate', 'Gb/s', true], fileRate: ['File rate', 'files/s', true],
  wireBytes: ['Bytes on the wire', 'bytes', false], wireRatio: ['Wire bytes per corpus byte', '×', false],
  wireRate: ['Wire rate', 'Gb/s', true], compressionRatio: ['Corpus bytes per wire byte', '×', true],
  retransmits: ['Retransmits', 'packets', false],
  networkRate: ['Link speed', 'Mbps', true], receiveRate: ['Receive speed', 'Mbps', true], sendRate: ['Send speed', 'Mbps', true],
  diskRate: ['Disk speed', 'Mbps', true], diskWriteRate: ['Destination write', 'Mbps', true], diskReadRate: ['Source read', 'Mbps', true],
  load: ['One-minute load', 'load', false], cpuCount: ['CPU count', 'CPUs', null], diskFree: ['Free space', 'bytes', true], diskTotal: ['Disk size', 'bytes', null],
};
export function definitions(ids = Object.keys(METRICS)) {
  return Object.fromEntries(ids.map((id) => {
    const spec = Object.hasOwn(METRICS, id) ? METRICS[id] : null;
    return [id, spec ? { label: spec[0], unit: spec[1], higherIsBetter: spec[2], reason: spec[2] === null ? 'descriptive quantity' : null }
      : { label: id, unit: null, higherIsBetter: null, reason: 'metric is not recognized by this adapter' }];
  }));
}
export function measured(value, reason = 'not collected') {
  return typeof value === 'number' && Number.isFinite(value) ? { value, reason: null } : { value: null, reason };
}
export function derived(values, calculate, reason) {
  if (values.some((m) => m.value === null)) return measured(null, reason || values.find((m) => m.value === null).reason);
  return measured(calculate(...values.map((m) => m.value)), reason || 'cannot calculate from these measurements');
}
