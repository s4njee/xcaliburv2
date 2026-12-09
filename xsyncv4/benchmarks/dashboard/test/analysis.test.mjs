process.env.TZ='UTC';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { existsSync, mkdtempSync, mkdirSync, writeFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createAnalysis, evidenceFor, reportBoundary, WINDOW, MODEL } from '../server/analysis.mjs';
// 1970-01-02 04:00 UTC: the first 4am boundary after the fixture's samples.
const MORNING=100800;

function fixture(t) {
  const root=mkdtempSync(join(tmpdir(),'xsdash-analysis-'));t.after(()=>rmSync(root,{recursive:true,force:true}));
  const key='lab/example/20261017T000000Z',dir=join(root,key);mkdirSync(dir,{recursive:true});
  writeFileSync(join(dir,'plan.json'),JSON.stringify({primary:'durable_s',control:'xs',arms:[{name:'xs'},{name:'tuned'}],cells:[{id:'cell',corpus:'small-flat',sender:'mac',receiver:'freya'}]}));
  const sample=(utc,arm,durable_s,valid=true)=>({utc_start:new Date(utc*1000).toISOString(),arm,durable_s,wall_s:durable_s-1,valid,cell_id:'cell',block:1,attempt:0,corpus_bytes:100000000,rev:'abc',stdout:'PRIVATE',argv:['SECRET']});
  writeFileSync(join(dir,'samples.jsonl'),[sample(100000-WINDOW-1,'xs',999),sample(100000-WINDOW,'xs',100),sample(99999,'tuned',50),sample(99999,'xs',1,false),sample(100000,'xs',999)].map(JSON.stringify).join('\n'));
  return {root,key};
}
const summary=(key)=>({model:'wrong-model',end:999999,commentary:{headline:'A quiet day with one clear win',paragraphs:['The tuned arm finished twice as fast on the one matched block.']},overview:'These experiments provided useful tuning insights. Here are the insights: Measured improvement.',insights:[{title:'Tuning',finding:'2× faster',evidence:'One matched block.',caveat:'Screening evidence only.',runKeys:[key]}],limitations:['One block.'],nextSteps:['Replicate.'],chartIds:['0-0-medianPairedSpeedVsControl'],tuningImplications:[{experiment:'example',recommendation:'Replicate',settings:[],tradeoffs:'Unknown',evidenceStrength:'One block',nextTest:'More blocks',runKeys:[key]}]});

test('24-hour evidence excludes outside samples, invalid times and sensitive fields; matches paired blocks',t=>{
 const {root}=fixture(t);const e=evidenceFor(root,100000-WINDOW,100000);
 assert.equal(e.samples,3);assert.equal(e.invalid,1);assert.equal(e.runs[0].cells.find(c=>c.arm==='tuned').medianPairedSpeedVsControl,2);
 assert.equal(e.runs[0].cells.find(c=>c.arm==='xs').medianSeconds,100);
 assert.ok(!JSON.stringify(e).includes('PRIVATE'));assert.ok(!JSON.stringify(e).includes('SECRET'));
});

test('reports close at 4am, use the exact Fable model, survive restart, and run once a day',async t=>{
 const {root,key}=fixture(t);let now=MORNING+60,calls=0;
 const client={messages:{create:async args=>{calls++;assert.equal(args.model,MODEL);return{model:MODEL,stop_reason:'end_turn',content:[{type:'text',text:JSON.stringify(summary(key))}]};}}};
 const a=createAnalysis({results:root,client,clock:()=>now});await a.tick();await a.tick();assert.equal(calls,1);assert.equal(a.state().reports.length,1);
 assert.equal(a.state().reports[0].start,MORNING-WINDOW);assert.equal(a.state().reports[0].end,MORNING);assert.equal(a.state().reports[0].samples,3);assert.equal(a.state().reports[0].model,MODEL);
 assert.equal(a.state().nextAt,MORNING+WINDOW);
 now=MORNING+WINDOW-1;const restarted=createAnalysis({results:root,client,clock:()=>now});await restarted.tick();assert.equal(restarted.documents().length,1);
 now++;await restarted.tick();assert.equal(restarted.documents().length,2);assert.equal(restarted.state().windows.length,2);
 assert.equal(restarted.state().reports[0].start,MORNING);assert.equal(restarted.state().reports[0].samples,0);assert.equal(calls,1);
});

test('RUN_NOW produces one report on the 24 hours up to now, then the 4am schedule resumes',async t=>{
 const {root,key}=fixture(t);let now=MORNING-100,calls=0;
 const client={messages:{create:async()=>{calls++;return{model:MODEL,stop_reason:'end_turn',content:[{type:'text',text:JSON.stringify(summary(key))}]};}}};
 mkdirSync(join(root,'analysis'),{recursive:true});writeFileSync(join(root,'analysis','reports.json'),JSON.stringify({reports:[{id:'old',start:MORNING-2*WINDOW,end:MORNING-WINDOW+1}],error:null,lastAttempt:0}));
 writeFileSync(join(root,'analysis','RUN_NOW'),'');
 const a=createAnalysis({results:root,client,clock:()=>now});await a.tick();
 assert.equal(calls,1);assert.equal(a.state().reports[0].start,now-WINDOW);assert.equal(a.state().reports[0].end,now);assert.ok(!existsSync(join(root,'analysis','RUN_NOW')));
 now+=99;await a.tick();assert.equal(a.documents().length,2);
 now+=300;await a.tick();assert.equal(a.documents().length,3);assert.equal(a.state().reports[0].end,MORNING);
});

test('the report boundary is the latest 4am on the server clock',()=>{
 assert.equal(reportBoundary(MORNING-1),MORNING-WINDOW);assert.equal(reportBoundary(MORNING),MORNING);assert.equal(reportBoundary(MORNING+WINDOW-1),MORNING);
});

test('unsupported citations fail visibly, retry with backoff, and do not publish invented reports',async t=>{
 const {root}=fixture(t);let now=MORNING,calls=0;
 const a=createAnalysis({results:root,clock:()=>now,log:{error(){}},client:{messages:{create:async()=>{calls++;return{model:MODEL,stop_reason:'end_turn',content:[{type:'text',text:JSON.stringify(summary('unknown'))}]};}}}});
 await a.tick();assert.equal(a.state().reports.length,0);assert.match(a.state().error,/retrying/);await a.tick();assert.equal(calls,1);now+=300;await a.tick();assert.equal(calls,2);
});

test('reports without the daily commentary are rejected and retried',async t=>{
 const {root,key}=fixture(t);
 const result=summary(key);delete result.commentary;
 const a=createAnalysis({results:root,clock:()=>MORNING,log:{error(){}},client:{messages:{create:async()=>({model:MODEL,stop_reason:'end_turn',content:[{type:'text',text:JSON.stringify(result)}]})}}});
 await a.tick();assert.equal(a.state().reports.length,0);assert.match(a.state().error,/retrying/);
});

test('no-data windows publish an explicit empty report without an API call',async t=>{
 const {root}=fixture(t);const a=createAnalysis({results:root,clock:()=>MORNING+2*WINDOW+1,client:{messages:{create(){throw Error('must not call');}}}});
 await a.tick();assert.equal(a.state().reports[0].samples,0);assert.equal(a.state().reports[0].model,null);
});

test('chart choices resolve to recorded values and the relay preserves reports on restart',async t=>{
 const {root}=fixture(t);
 const {chartCandidates}=await import('../server/analysis.mjs');
 const charts=chartCandidates(evidenceFor(root,100000-WINDOW,100000));
 const speed=charts.find(c=>c.metric==='medianPairedSpeedVsControl');
 assert.equal(speed.values.find(v=>v.arm==='tuned').value,2);
 assert.equal(speed.values.find(v=>v.arm==='tuned').blocks,1);
 const {Hub}=await import('../relay/src/index.js');
 const stored=new Map();const ctx={blockConcurrencyWhile:fn=>fn(),storage:{get:async k=>stored.get(k),put:async(k,v)=>stored.set(k,structuredClone(v)),setAlarm:async()=>{}},getWebSockets:()=>[]};
 const hub=new Hub(ctx,{});await hub.ready;
 const detail={model:MODEL,reports:[{charts}],intervalHours:24};
 const response=await hub.ingest(JSON.stringify({messages:[{type:'analysis',detail}]}));assert.equal(response.status,200);await hub.alarm();
 const restarted=new Hub(ctx,{});await restarted.ready;
 const served=await(await restarted.fetch(new Request('https://hub/api/analysis'))).json();assert.deepEqual(served,JSON.parse(JSON.stringify(detail)));
});

test('analysis endpoint works with a pre-deployment hub and still enforces read access',async()=>{
 const {default:worker}=await import('../relay/src/index.js');
 const analysis={model:MODEL,reports:[{overview:'Report'}]};
 const env={PUBLIC_READ:'true',HUB:{idFromName:()=> 'lab',get:()=>({fetch:async request=>{
   assert.equal(new URL(request.url).pathname,'/api/state');
   return Response.json({analysis});
 }})}};
 const response=await worker.fetch(new Request('https://dashboard/api/analysis'),env);
 assert.equal(response.status,200);assert.deepEqual(await response.json(),analysis);
 const denied=await worker.fetch(new Request('https://dashboard/api/analysis'),{PUBLIC_READ:'false'});
 assert.equal(denied.status,503);
});

test('every analysis window is indexed and archived documents survive a relay restart',async t=>{
 const {root}=fixture(t);
 const archive=join(root,'analysis');mkdirSync(archive,{recursive:true});
 const reports=Array.from({length:20},(_,i)=>({id:new Date((200000-i*WINDOW)*1000).toISOString(),start:200000-(i+1)*WINDOW,end:200000-i*WINDOW,samples:1}));
 writeFileSync(join(archive,'reports.json'),JSON.stringify({reports,error:null,lastAttempt:0}));
 const a=createAnalysis({results:root,client:{}});assert.equal(a.state().windows.length,20);assert.equal(a.state().reports.length,1);assert.deepEqual(a.document(reports[19].id),reports[19]);assert.equal(a.document('missing'),null);
 const {Hub}=await import('../relay/src/index.js');const {pack}=await import('../schema/codec.mjs');
 const storage=new Map();const ctx={blockConcurrencyWhile:fn=>fn(),storage:{get:async k=>storage.get(k),put:async(k,v)=>storage.set(k,structuredClone(v)),setAlarm:async()=>{}},getWebSockets:()=>[]};
 const hub=new Hub(ctx,{});await hub.ready;
 const report=reports[19];const result=await hub.ingest(JSON.stringify({messages:[{type:'analysis-report',key:report.id,detail:await pack(report)}]}));
 assert.equal(result.status,200);assert.equal(result.headers.get('x-dashboard-analysis-archive'),'1');
 const restarted=new Hub(ctx,{});await restarted.ready;
 const response=await restarted.fetch(new Request('https://hub/api/analysis/report?window='+encodeURIComponent(report.id)));
 assert.equal(response.status,200);assert.deepEqual(await response.json(),report);
 const bad=await restarted.ingest(JSON.stringify({messages:[{type:'analysis-report',key:'not-an-id',detail:await pack(report)}]}));assert.equal(bad.status,400);
});

test('public window selection returns the requested archived report and rejects invalid IDs',async()=>{
 const {default:worker}=await import('../relay/src/index.js');
 const report={id:'2026-10-17T12:00:00.000Z',start:1,end:21601};
 const env={PUBLIC_READ:'true',HUB:{idFromName:()=> 'lab',get:()=>({fetch:async request=>{
  const url=new URL(request.url);
  if(url.pathname==='/api/state')return Response.json({analysis:{reports:[],windows:[report]}});
  assert.equal(url.pathname,'/api/analysis/report');assert.equal(url.searchParams.get('window'),report.id);return Response.json(report);
 }})}};
 const response=await worker.fetch(new Request('https://dashboard/api/analysis?window='+encodeURIComponent(report.id)),env);
 assert.equal(response.status,200);assert.deepEqual(await response.json(),report);
 const bad=await worker.fetch(new Request('https://dashboard/api/analysis?window=invalid'),env);assert.equal(bad.status,400);
});

test('signed archive pushes use the archive object without disturbing the live feed',async()=>{
 const {default:worker}=await import('../relay/src/index.js');const {createHmac}=await import('node:crypto');
 const destinations=[];const secret='test-only';
 const env={INGEST_SECRET:secret,HUB:{idFromName:name=>{destinations.push(name);return name;},get:()=>({fetch:async()=>new Response('ok')})}};
 for(const type of ['analysis-report','analysis']){
  const body=JSON.stringify({messages:[{type}]}),stamp=String(Date.now());
  const signature=createHmac('sha256',secret).update(`${stamp}.${body}`).digest('hex');
  const response=await worker.fetch(new Request('https://dashboard/ingest',{method:'POST',body,headers:{'x-timestamp':stamp,'x-signature':signature}}),env);assert.equal(response.status,200);
 }
 assert.deepEqual(destinations,['analysis-archive','lab']);
});

const LOG=`# Development log

| Date | Change | Commit | Status |
|---|---|---|---|
| 1970-01-02 | Fewer receiving workers | \`abc\` | Branch \`engine/x\`; confirming |

## Engine changes

### 1969-12-30 · An older change (\`old\`, merged)

**The data.** Old.

### 1970-01-02 · Fewer receiving workers (\`abc\`, branch \`engine/x\`)

**The data.** Four workers beat sixteen.

## Lab changes the data called for

- **1970-01-01 · Trim the scratch drive.** The drive slowed down.
  It now trims before each run.
`;
test('the development log parses its table, engine entries and lab bullets, and a window keeps its own days',async t=>{
 const {parseDevelopment,developmentFor}=await import('../server/development.mjs');
 const parsed=parseDevelopment(LOG);
 assert.deepEqual(parsed.table,[{date:'1970-01-02',change:'Fewer receiving workers',commit:'abc',status:'Branch `engine/x`; confirming'}]);
 assert.deepEqual(parsed.entries.map(e=>[e.date,e.kind]),[['1969-12-30','engine'],['1970-01-02','engine'],['1970-01-01','lab']]);
 assert.equal(parsed.entries[2].title,'Trim the scratch drive');assert.equal(parsed.entries[2].text,'The drive slowed down.\nIt now trims before each run.');
 const root=mkdtempSync(join(tmpdir(),'xsdash-dev-'));t.after(()=>rmSync(root,{recursive:true,force:true}));
 writeFileSync(join(root,'development.md'),LOG);
 assert.deepEqual(developmentFor(join(root,'development.md'),MORNING-WINDOW,MORNING).entries.map(e=>e.date),['1970-01-02','1970-01-01']);
 assert.equal(developmentFor(join(root,'missing.md'),0,1),null);
});

test('reports summarise the window\'s development entries, or say plainly that nothing changed',async t=>{
 const {root,key}=fixture(t);
 const {NO_DEVELOPMENT}=await import('../server/analysis.mjs');
 const file=join(root,'development.md');writeFileSync(file,LOG);
 const change={date:'1970-01-02',title:'Fewer receiving workers',why:'Four beat sixteen.',evidence:'This window tested it.',status:'Confirming',runKeys:[key,'lab/elsewhere/x']};
 let sent;
 const reply=development=>({messages:{create:async args=>{sent=JSON.parse(args.messages[0].content);return{model:MODEL,stop_reason:'end_turn',content:[{type:'text',text:JSON.stringify({...summary(key),...(development?{development}:{})})}]};}}});
 const a=createAnalysis({results:root,developmentFile:file,client:reply({summary:'Workers were capped.',changes:[change,{...change,title:'Trim'}]}),clock:()=>MORNING});await a.tick();
 assert.equal(sent.development.entries.length,2);assert.equal(a.state().reports[0].development.summary,'Workers were capped.');
 assert.deepEqual(a.state().reports[0].development.changes[0].runKeys,[key]);
 writeFileSync(file,LOG.replace(/1970-01-0[12]/g,'1969-12-29'));rmSync(join(root,'analysis'),{recursive:true});
 const quiet=createAnalysis({results:root,developmentFile:file,client:reply(null),clock:()=>MORNING});await quiet.tick();
 assert.equal(sent.development,undefined);assert.deepEqual(quiet.state().reports[0].development,{summary:NO_DEVELOPMENT,changes:[]});
});

test('a missing development summary is rejected when the window has log entries',async t=>{
 const {root,key}=fixture(t);
 const file=join(root,'development.md');writeFileSync(file,LOG);
 const a=createAnalysis({results:root,developmentFile:file,clock:()=>MORNING,log:{error(){}},client:{messages:{create:async()=>({model:MODEL,stop_reason:'end_turn',content:[{type:'text',text:JSON.stringify(summary(key))}]})}}});
 await a.tick();assert.equal(a.state().reports.length,0);assert.match(a.state().error,/retrying/);
});
