import {test}from'node:test';import assert from'node:assert/strict';
import {researchCharts}from'../src/analysis-data.ts';import{scalingParameters}from'../server/analysis-parameters.mjs';
const factors={id:'cell',corpus:'small-flat',sender:'mac',receiver:'freya',bytes:2**30,cache:'warm',scenario:'fresh',client:'sender'};
const row=(arm,gbps,cpu,speed,paired=2)=>({factors,arm,medianGbps:gbps,medianClientCpuSeconds:cpu,medianSeconds:10,medianPairedSpeedVsControl:speed,pairedBlocks:paired,blocks:paired,validSamples:paired});
const run=(cells,arms=[])=>({key:'lab/test/run',experiment:'test',primary:'durable_s',control:'base',cells,arms});
test('heatmap has per-control matched ratios, preliminary counts, and empty cells instead of invented values',()=>{
 const r=run([row('base',1,1,1),row('a',2,2,2),{...row('b',1,1,null,0),factors:{...factors,id:'other',corpus:'mixed'}}]);
 const c=researchCharts([r]).overview[0];assert.equal(c.kind,'heatmap');assert.ok(!c.columns.includes('base'));assert.equal(c.cells[0][0].medianPairedSpeedVsControl,2);assert.equal(c.cells[0][1],null);assert.equal(c.preliminary,true);assert.equal(c.minBlocks,2);
});
test('CPU plots normalize by GiB and separate client machines; zero CPU is a measurement',()=>{
 const f={...factors,bytes:2*(2**30)};
 const r=run([row('a',2,4,1),row('b',3,8,1.5),row('c',5,0,2)].map(r=>({...r,factors:f})),[{name:'a',tool:'xs'},{name:'b',tool:'xs'},{name:'c',client:'receiver',tool:'pipe'}]);
 const plots=researchCharts([r]).details.filter(c=>c.kind==='efficiency');assert.equal(plots.length,1);assert.equal(plots[0].host,'mac');assert.deepEqual(plots[0].points.map(p=>p.cpuPerGiB),[2,4]);
 const same=run([row('a',1,0,1),row('b',2,2,2)],[{name:'a',tool:'xs'},{name:'b',tool:'xs'}]);assert.equal(researchCharts([same]).details.find(c=>c.kind==='efficiency').points[0].cpuPerGiB,0);
});
test('scaling curves use explicit counts with all other settings held fixed, not arm names',()=>{
 const a={name:'one',tool:'pipe',streams:1,codec:'none',local:true},b={...a,name:'four',streams:4};
 const arms=[a,b].map(a=>({name:a.name,...scalingParameters(a)}));const cells=[row('one',1,1,1),row('four',2,2,2)];
 const c=researchCharts([run(cells,arms)]).details.find(c=>c.kind==='scaling');assert.deepEqual(c.points.map(p=>p.count),[1,4]);assert.equal(c.preliminary,true);
 const changed=[a,{...b,codec:'zstd1'}].map(a=>({name:a.name,...scalingParameters(a)}));assert.equal(researchCharts([run(cells,changed)]).details.filter(c=>c.kind==='scaling').length,0);
 assert.equal(researchCharts([run([row('local-x1',1,1,1),row('local-x4',2,2,2)])]).details.filter(c=>c.kind==='scaling').length,0);
});
test('worker extraction preserves other tuning and binary differences without publishing raw commands',()=>{
 const a={name:'a',tool:'xs',flags:['-a','--jobs=4'],sha256:{mac:'abc'},binary:{mac:'/PRIVATE/binary'}};
 const b={...a,name:'b',flags:['-a','--jobs=8']};
 const pa=scalingParameters(a),pb=scalingParameters(b);assert.equal(pa.scales[0].count,4);assert.equal(pa.scales[0].group,pb.scales[0].group);
 assert.notEqual(pa.scales[0].group,scalingParameters({...b,sha256:{mac:'different'}}).scales[0].group);
 assert.notEqual(pa.scales[0].group,scalingParameters({...b,flags:['-az','--jobs=8']}).scales[0].group);
 assert.ok(!JSON.stringify(pa).includes('PRIVATE'));
 const receiver=scalingParameters({tool:'xs',tune:{receiver:'jobs=8,batch=64'}});assert.equal(receiver.scales[0].dimension,'receiver workers');
});
test('missing byte counts do not create CPU plots and separate runs remain separate heatmaps',()=>{
 const r=run([row('a',1,1,1),row('b',2,2,2)].map(r=>({...r,factors:{...factors,bytes:null}})));
 const charts=researchCharts([r,{...r,key:'other',control:'different'}]);assert.equal(charts.overview.length,2);assert.equal(charts.details.filter(c=>c.kind==='efficiency').length,0);
});
