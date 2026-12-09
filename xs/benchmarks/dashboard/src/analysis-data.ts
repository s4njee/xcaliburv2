export interface Factors { id?: string; corpus: string; sender: string; receiver: string; bytes?: number; scenario?: string; cache?: string; client?: string }
export interface EvidenceRow { factors: Factors; arm: string; validSamples: number; pairedBlocks: number; blocks?: number;
  medianSeconds: number | null; medianGbps: number | null; medianClientCpuSeconds: number | null; medianPairedSpeedVsControl: number | null }
export interface RecordedArm {name: string; tool?: string; client?: string | null; scales?: {dimension: string; count: number; group: string}[]}
export interface EvidenceRun { key: string; experiment: string; primary: string; control?: string; question?: string | null; cells: EvidenceRow[]; arms?: RecordedArm[] }
interface Base {id: string;runKey: string;control: string;title: string;corpus?: string;takeaway: string;note: string;minBlocks: number;preliminary: boolean;arms: string[];referenceGbps?: number}
export interface Heatmap extends Base {kind:'heatmap';columns:string[];labels:string[];cells:(EvidenceRow|null)[][]}
export interface Efficiency extends Base {kind:'efficiency';host:string;points:{arm:string;cpuPerGiB:number;gbps:number;samples:number;blocks:number}[]}
export interface Scaling extends Base {kind:'scaling';dimension:string;points:{arm:string;count:number;gbps:number;samples:number;blocks:number}[]}
export type ResearchChart=Heatmap|Efficiency|Scaling;
const positive=(n:number|null|undefined):n is number=>typeof n==='number'&&Number.isFinite(n)&&n>0;
const fixed=(n:number)=>n.toLocaleString(undefined,{maximumFractionDigits:2});
const blocks=(row:EvidenceRow)=>row.blocks??0;
function groups(run:EvidenceRun):EvidenceRow[][] {
  const map=new Map<string,EvidenceRow[]>();
  for(const row of run.cells){const key=JSON.stringify(row.factors);if(!map.has(key))map.set(key,[]);map.get(key)!.push(row);}
  return [...map.values()];
}
function base(run:EvidenceRun,id:string,title:string,rows:EvidenceRow[],corpus?:string):Base {
  const minBlocks=Math.min(...rows.map(blocks));
  return{id,runKey:run.key,control:run.control??'control',title,corpus,takeaway:'',note:'Window-only medians; descriptive evidence, not a significance test.',minBlocks,preliminary:minBlocks<5,arms:rows.map(r=>r.arm)};
}
export function researchCharts(runs:EvidenceRun[]):{overview:Heatmap[];details:(Efficiency|Scaling)[]} {
 const overview:Heatmap[]=[],efficiency:Efficiency[]=[],scaling:Scaling[]=[];
 runs.forEach((run,ri)=>{
  const sets=groups(run);
  const columns=[...new Set(run.cells.map(r=>r.arm))].filter(arm=>arm!==run.control);
  const comparable=sets.map(rows=>({rows,cells:columns.map(arm=>rows.find(r=>r.arm===arm&&positive(r.medianPairedSpeedVsControl)&&r.pairedBlocks>0)??null)})).filter(s=>s.cells.some(Boolean));
  if(comparable.length&&columns.length){
    const shown=comparable.slice().sort((a,b)=>Math.max(...b.cells.map(c=>c?Math.abs(Math.log2(c.medianPairedSpeedVsControl!)):0))-Math.max(...a.cells.map(c=>c?Math.abs(Math.log2(c.medianPairedSpeedVsControl!)):0))).slice(0,24);
    const rows=shown.flatMap(s=>s.cells.filter((c):c is EvidenceRow=>!!c));
    const minimum=Math.min(...rows.map(r=>r.pairedBlocks));
    const above=comparable.flatMap(s=>s.cells).filter(c=>c&&c.medianPairedSpeedVsControl!>1).length;
    const total=comparable.flatMap(s=>s.cells).filter(Boolean).length;
    const chart:Heatmap={...base(run,`heat-${ri}`,`Speed vs ${run.control??'control'} across workloads · ${run.experiment}`,rows),kind:'heatmap',columns,
      labels:shown.map(s=>{const f=s.rows[0].factors;return `${f.corpus} · ${f.sender} > ${f.receiver} · ${f.scenario??''}/${f.cache??''}`;}),cells:shown.map(s=>s.cells),
      minBlocks:minimum,preliminary:minimum<5,
      takeaway:`Measured speed was above ${run.control??'the control'} in ${above} of ${total} recorded comparisons; colour shows the size of the difference.`,
      note:`Each cell uses matched blocks against ${run.control??'the control'} within one workload and direction. Blank cells have no matched comparison. ${minimum<5?'Some cells have fewer than five matched blocks and are preliminary. ':''}${comparable.length>shown.length?`Showing ${shown.length} of ${comparable.length} workloads with the largest measured differences; all rows remain in the evidence table. `:''}No significance claim.`};
    overview.push(chart);
  }
  sets.forEach((rows,ci)=>{
    const f=rows[0].factors;
    const byHost=new Map<string,EvidenceRow[]>();
    for(const row of rows){
      const arm=run.arms?.find(a=>a.name===row.arm);
      const role=arm?.client??(arm&&arm.tool!=='pipe'?f.client:null);
      const host=role==='sender'?f.sender:role==='receiver'?f.receiver:null;
      if(!host||!positive(f.bytes)||!positive(row.medianGbps)||row.medianClientCpuSeconds==null||!Number.isFinite(row.medianClientCpuSeconds)||row.medianClientCpuSeconds<0)continue;
      if(!byHost.has(host))byHost.set(host,[]);byHost.get(host)!.push(row);
    }
    for(const [host,valid] of byHost){
      if(valid.length<2)continue;
      const points=valid.map(r=>({arm:r.arm,cpuPerGiB:r.medianClientCpuSeconds!/(f.bytes!/(2**30)),gbps:r.medianGbps!,samples:r.validSamples,blocks:blocks(r)}));
      const fastest=points.reduce((a,b)=>a.gbps>b.gbps?a:b),cheapest=points.reduce((a,b)=>a.cpuPerGiB<b.cpuPerGiB?a:b);
      efficiency.push({...base(run,`cpu-${ri}-${ci}-${host}`,`CPU cost vs throughput · ${f.corpus} (${f.sender} → ${f.receiver})`,valid,f.corpus),kind:'efficiency',host,points,referenceGbps:rows.find(r=>r.arm===run.control)?.medianGbps??undefined,
        takeaway:fastest.arm===cheapest.arm?`${fastest.arm} had both the highest measured throughput and lowest client CPU cost in this cell.`:`${fastest.arm} had the highest measured throughput; ${cheapest.arm} used the least client CPU per GiB.`,
        note:`Client CPU is measured on ${host}, normalized by corpus GiB. Same workload, direction, cache and duration metric (${run.primary}); peer CPU is not included. Hollow points have fewer than five blocks.`});
    }
    const curves=new Map<string,{dimension:string;items:{row:EvidenceRow;count:number}[]}>();
    for(const row of rows){
      if(!positive(row.medianGbps))continue;
      for(const scale of run.arms?.find(a=>a.name===row.arm)?.scales??[]){
        const key=`${scale.dimension}:${scale.group}`;
        if(!curves.has(key))curves.set(key,{dimension:scale.dimension,items:[]});
        curves.get(key)!.items.push({row,count:scale.count});
      }
    }
    for(const [key,curve]of curves){
      const items=curve.items.sort((a,b)=>a.count-b.count);
      if(items.length<2||new Set(items.map(i=>i.count)).size!==items.length)continue;
      const points=items.map(({row,count})=>({arm:row.arm,count,gbps:row.medianGbps!,samples:row.validSamples,blocks:blocks(row)}));
      const best=points.reduce((a,b)=>a.gbps>b.gbps?a:b),first=points[0];
      scaling.push({...base(run,`scale-${ri}-${ci}-${key}`,`${curve.dimension} scaling · ${f.corpus} (${f.sender} → ${f.receiver})`,items.map(i=>i.row),f.corpus),kind:'scaling',dimension:curve.dimension,points,referenceGbps:rows.find(r=>r.arm===run.control)?.medianGbps??first.gbps,
        takeaway:`${best.count} ${curve.dimension} delivered the highest measured throughput among the tested counts (${fixed(best.gbps)} Gb/s, ${fixed(best.gbps/first.gbps)}× the lowest-count result).`,
        note:`Counts come from recorded settings. Other arm settings and revisions are held fixed. Dotted connections join measured points; they do not predict untested counts. ${items.some(i=>blocks(i.row)<5)?'Preliminary: fewer than five blocks at some counts.':''}`});
    }
  });
 });
 // Keep the leading findings readable; every source measurement stays in the tables.
 efficiency.sort((a,b)=>Math.max(...b.points.map(p=>p.gbps))/Math.min(...b.points.map(p=>p.gbps))-Math.max(...a.points.map(p=>p.gbps))/Math.min(...a.points.map(p=>p.gbps)));
 return{overview,details:[...scaling.slice(0,3),...efficiency.slice(0,3)]};
}
