import { composeTemplates, holochartTemplate, type ChartTheme } from './charts';
import { esc } from './format';
import type { ResearchChart } from './analysis-data';
import type { FigureInput } from '@mk7s/holochart';
import { comparisonColor, FASTER_BLUE, SLOWER_RED } from './performance-colors';

export function researchFigure(host:HTMLElement,chart:ResearchChart){
 return(theme:ChartTheme):FigureInput=>{
  const muted=theme.colors?.muted??'#888';
  const common={template:composeTemplates(holochartTemplate,theme.template),paper_bgcolor:'rgba(0,0,0,0)',plot_bgcolor:'rgba(0,0,0,0)',
    margin:{l:55,r:20,t:10,b:60},showlegend:false,font:{size:10},hovermode:'closest'};
  if(chart.kind==='heatmap'){
    const values=chart.cells.flatMap(row=>row.flatMap(c=>c?[Math.log2(c.medianPairedSpeedVsControl!)]:[]));
    const span=Math.min(2,Math.max(.25,...values.map(Math.abs)));
    // The chart parser accepts concrete colours, not CSS color-mix() surfaces.
    const background=getComputedStyle(document.documentElement).backgroundColor;
    return{data:[{type:'heatmap',x:chart.columns,y:chart.labels,z:chart.cells.map(row=>row.map(c=>c?Math.log2(c.medianPairedSpeedVsControl!):null)),
      text:chart.cells.map(row=>row.map(c=>c?`${c.medianPairedSpeedVsControl!.toFixed(2)}×${c.pairedBlocks<5?'*':''}`:'')),
      texttemplate:'%{text}',textfont:{size:10},
      hovertext:chart.cells.map((row,i)=>row.map((c,j)=>c?`${esc(chart.labels[i])}<br>${esc(chart.columns[j])}: ${c.medianPairedSpeedVsControl!.toFixed(3)}× ${esc(chart.control)}<br>${c.pairedBlocks} matched blocks · ${c.validSamples} valid samples${c.pairedBlocks<5?'<br>Preliminary: fewer than five matched blocks':''}`:'No matched comparison')),
      hovertemplate:'%{hovertext}<extra></extra>',hoverongaps:false,xgap:3,ygap:3,zmin:-span,zmax:span,
      colorscale:[[0,SLOWER_RED],[.5,background],[1,FASTER_BLUE]],
      colorbar:{title:{text:`vs ${chart.control}`},tickvals:[-span,0,span],ticktext:[`${(2**-span).toFixed(2)}×`,'1×',`${(2**span).toFixed(2)}×`],thickness:10}}],
      layout:{...common,height:Math.max(280,chart.labels.length*34+100),margin:{l:205,r:65,t:10,b:65},
        xaxis:{tickangle:-15,fixedrange:true,tickfont:{size:10}},yaxis:{autorange:'reversed',fixedrange:true,automargin:true,tickfont:{size:9}}}}as unknown as FigureInput;
  }
  const performance=(value:number)=>comparisonColor(value,chart.referenceGbps,true,muted);
  if(chart.kind==='efficiency')return{data:chart.points.map((p,i)=>({type:'scatter',mode:'markers+text',name:p.arm,
    x:[p.cpuPerGiB],y:[p.gbps],text:[p.arm],textposition:'top center',textfont:{size:9},
    marker:{size:11,color:performance(p.gbps),symbol:p.blocks<5?'circle-open':'circle',line:{width:2}},
    hovertemplate:`${esc(p.arm)}<br>%{x:.2f} client CPU s/GiB<br>%{y:.3f} Gb/s<br>${p.samples} valid samples · ${p.blocks} blocks${p.blocks<5?'<br>Preliminary':''}<extra></extra>`})),
    layout:{...common,height:300,xaxis:{title:{text:`Client CPU on ${chart.host} (s/GiB)`},rangemode:'tozero',fixedrange:true},yaxis:{title:{text:'Delivered throughput (Gb/s)'},rangemode:'tozero',fixedrange:true}}}as unknown as FigureInput;
  return{data:[{type:'scatter',mode:'lines+markers',name:chart.dimension,x:chart.points.map(p=>p.count),y:chart.points.map(p=>p.gbps),
    line:{color:muted,width:2,dash:'dot'},marker:{size:10,color:chart.points.map(p=>performance(p.gbps)),symbol:chart.points.map(p=>p.blocks<5?'circle-open':'circle')},
    hovertext:chart.points.map(p=>`${esc(p.arm)}<br>${p.count} ${esc(chart.dimension)}<br>${p.gbps.toFixed(3)} Gb/s<br>${p.samples} valid samples · ${p.blocks} blocks${p.blocks<5?'<br>Preliminary':''}`),hovertemplate:'%{hovertext}<extra></extra>'}],
    layout:{...common,height:280,xaxis:{title:{text:chart.dimension},tickvals:chart.points.map(p=>p.count),fixedrange:true},yaxis:{title:{text:'Delivered throughput (Gb/s)'},rangemode:'tozero',fixedrange:true}}}as unknown as FigureInput;
 };
}
