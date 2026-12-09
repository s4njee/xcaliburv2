import { createHash } from 'node:crypto';
const positive = value => Number.isInteger(value) && value > 0;
const hash = value => createHash('sha256').update(JSON.stringify(value)).digest('hex').slice(0,24);
// Scaling curves require an explicitly recorded count. Names such as "best"
// never imply a setting; fingerprints keep other settings and revisions fixed.
export function scalingParameters(arm) {
  const base = {...arm};
  for (const key of ['name','binary']) delete base[key];
  const scales=[];
  if (positive(arm.streams)) {
    const config={...base};delete config.streams;
    scales.push({dimension:'streams',count:arm.streams,group:hash(config)});
  }
  const flags=arm.flags||[];
  let jobs=null;
  const filtered=[];
  for(let i=0;i<flags.length;i++){
    const match=String(flags[i]).match(/^(?:-j|--jobs=)(\d+)$/);
    if(match&&positive(Number(match[1])))jobs=Number(match[1]);
    else if(['-j','--jobs'].includes(flags[i])&&/^\d+$/.test(flags[i+1]||'')){jobs=Number(flags[++i]);}
    else filtered.push(flags[i]);
  }
  if(positive(jobs))scales.push({dimension:'workers',count:jobs,group:hash({...base,flags:filtered})});
  for(const side of ['sender','receiver']){
    const value=arm.tune?.[side];
    if(typeof value!=='string')continue;
    const match=value.match(/(?:^|[\s,])jobs=(\d+)(?=$|[\s,])/);
    if(!match||!positive(Number(match[1])))continue;
    const cleaned=value.split(/[\s,]+/).filter(s=>s&&!/^jobs=\d+$/.test(s)).join(',');
    scales.push({dimension:`${side} workers`,count:Number(match[1]),group:hash({...base,tune:{...base.tune,[side]:cleaned}})});
  }
  return {client:arm.client==='sender'||arm.client==='receiver'?arm.client:null,scales};
}
