import { test } from 'node:test';
import assert from 'node:assert/strict';
import { windowDate, windowsForDate, selectedWindow } from '../src/analysis-windows.ts';

// Calendar selection must follow the reader's day, including windows near UTC midnight.
process.env.TZ='America/Chicago';
const window=(id,start)=>({id,start:Date.parse(start)/1000,end:Date.parse(start)/1000+21600});
const older=window('older','2026-10-17T02:00:00Z');
const newer=window('newer','2026-10-17T12:00:00Z');
test('calendar uses local start dates and offers all windows when cleared',()=>{
 assert.equal(windowDate(older.start),'2026-10-16');
 assert.deepEqual(windowsForDate([older,newer],'2026-10-16'),[older]);
 assert.deepEqual(windowsForDate([older,newer],''),[newer,older]);
 assert.deepEqual(windowsForDate([older,newer],'2026-10-15'),[]);
});
test('latest is default, explicit archived selection stays selected, and an empty day has no report',()=>{
 const windows=windowsForDate([older,newer],'');
 assert.equal(selectedWindow(windows,'').id,'newer');
 assert.equal(selectedWindow(windows,'older').id,'older');
 assert.equal(selectedWindow(windowsForDate(windows,'2026-10-17'),'older').id,'newer');
 assert.equal(selectedWindow([],'older'),null);
});

test('the latest window is the one that ended last, even when it started earlier',()=>{
 const sixHour={id:'six',start:Date.UTC(2026,9,19,6,44)/1000,end:Date.UTC(2026,9,19,12,44)/1000};
 const manual={id:'manual',start:Date.UTC(2026,9,18,13,19)/1000,end:Date.UTC(2026,9,19,13,19)/1000};
 assert.equal(selectedWindow(windowsForDate([sixHour,manual],''),'')?.id,'manual');
});
