// ---- admin login (auth.rs) ----
// Login lives on its own page (/login). This page is only served to a signed-in admin: the server redirects an
// unauthenticated browser here → /login. A 401 on any API call (session expired) sends us back to /login.
async function logout(){try{await fetch('/api/auth/logout',{method:'POST'});}catch(e){}
  try{localStorage.removeItem(SK_KEY);}catch(e){}location.replace('/login');}

// Everything an element may name in data-click / data-change / data-input (see act()). Called as f(...args, el, event).
const ACTIONS={
  noop(){},   // a cell that must not open its row (checkbox column)
  go(p,el,e){e.preventDefault();history.pushState(null,'','/'+p);showPage(p);},
  href(url){location.href=url;},
  mFilter(){mPage=1;renderMachines();},
  dvToggle:(k,el)=>dvToggle(k,el.checked), dvSelectAll:el=>dvSelectAll(el.checked),
  wake,manage,regMachine,loadStatus,setBase,clearMFilters,mPrev,mNext,mPageSize,setKey,rearmKey,
  loadDevices,dvOpen,dvSave,dvDelete,dvClose,dvBulk,dvRegister,dvImport,dvAdd,dvRender,dvHide,dvBroomDisk,
  volMove,volFormat,volFolder,volRemove,loadServerDisks,prioMove,prioRemove,prioAdd,
  userAdd,userRole,userPw,userDel,rekey,saveDnsGate,dnsResolveShow,
  loadImages,addImage,setDefault,toggleCache,toggleSsd,togglePreload,editImgGroups,republish,showVersions,exportImage,editBoot,delImage,
  snapshotImage,dedupImage,rollbackImage,versionToImage,deleteVersion,
  loadGames,saveGames,toggleGamesRam,editGames,delGames,
  loadDiskless,dlOsChanged,mPower,mSelOne,mSelAll,hwToggle,hwDisplay,mDisplay,mDispRes,grpNew,startOnboard,cancelOnboard,retryOnboard,verToggle,verPin,verDrop,verKeepFree,setRoom,setWindows,noticeDismiss,vmSize,dlRebuild,setHook,hookOut,hookPick,roleSave,roleAdd,roleDel,vmStop,saveGolden,delGolden,
  dvNext,loadDiag,dgStart,dgGolden,dgPower,dgCancel,dgDelete,dgOpen,dgPickOne,dgPickGroup,dgPickNone,dgBatch,dgBatchEnd,loadMaint,mtForm,mtPcChanged,mtStart,mtAskDone,mtPower,mtWake,mtEndAsk,mtSave,mtDiscard,mtSaveAll,editGolden,isoOs,delIso,setPlace,uploadIso,dlUploadGolden,
  loadDrivers,uploadDriver,nicDrivers,saveDrvTargets,delDriver,
  loadGroups,editGroup,closeGroup,saveGroup,createGroup,renameGroup,deleteGroup,saveNewMachines,
  loadServer,loadServers,svInvite,svJoin,svEdit,svClose,svSave,svRemove,svLeave,svHome,svHomeAuto,svSpread,svLead,svUpdate,svAsideDone,loadBench,loadBenchHist,logsReload,logsFollow,logsSearch,benchServer,benchRequest:()=>benchAsk(false),benchCancel:()=>benchAsk(true),bSelAll,
  pkInstall,applyDhcp,applyHostIp,rollbackHostIp,savePw,saveCafe,updCheck,updNow,updTag,updAuto,updSchedule,updUnschedule,updDismiss,setTimeout_,setPcMenu,setBootDebug,tlsOn,tlsUpload,tlsSelfSigned,setZramReserve,setAlert,setSsd,gsMode,setGoldenStreams,logout,
  remoteTo,rmGo,rmConnect,rmClose,rmBack,rmWallSize,rmWallFilter,rmWallPrev,rmWallNext,rmQuality,rmFull,rmSas,rmWin,rmAltTab,rmPaste,loadRemote,
};

// A stream of server events, for every tab of this browser through ONE connection. A browser gives a site six
// connections, and a stream of its own in each tab left none for anything else once six tabs were open — every
// page then waited forever. The tab holding the Web Lock `name` keeps the stream and passes each event on
// (BroadcastChannel); when it closes or lets go, the next tab takes over. `quiet` ms without any event (the tab
// holding it was put to sleep by the browser) → this tab opens its own; 0 = never. A browser without these two
// opens a stream per tab, as before. `on(type, data)`: the stream's events, plus 'up' / 'down' (connected / lost).
// Returns what ends this tab's part.
function sharedStream(name,url,types,on,quiet){
  const shared=typeof BroadcastChannel==='function'&&navigator.locks&&navigator.locks.request;
  const ch=shared?new BroadcastChannel(name):null,ac=shared?new AbortController():null;
  let es=null,letGo=null,ended=false,last=Date.now();
  const got=(type,data)=>{last=Date.now();on(type,data);};
  if(ch)ch.onmessage=e=>got(e.data.type,e.data.data);
  const pass=(type,data)=>{got(type,data);if(ch)ch.postMessage({type,data});};
  const open=()=>new Promise(res=>{ // settles only when this tab lets go: the stream and the lock are its until then
    if(es||ended){res();return;}
    letGo=res;es=new EventSource(url);
    for(const t of types)es.addEventListener(t,e=>pass(t,e.data));
    es.addEventListener('logout',()=>{es.close();pass('logout','');});
    es.onerror=()=>pass('down','');
    es.onopen=()=>pass('up','');
  });
  if(shared)navigator.locks.request(name,{signal:ac.signal},open).catch(()=>{});else open();
  const timer=shared&&quiet?setInterval(()=>{if(!es&&Date.now()-last>quiet)open();},5000):0;
  return ()=>{ended=true;clearInterval(timer);if(ac)ac.abort();if(es){es.close();es=null;}if(letGo)letGo();if(ch)ch.close();};
}
// The server's own events: alive, job status, the server's load.
function onServerEvent(type,data){
  if(type==='ping')alive();
  else if(type==='job'){alive();const d=JSON.parse(data);showJob(d.name,d.status);}
  else if(type==='res'){alive();const d=JSON.parse(data);showRes(d);resSample(d);drawCharts();}
  // The server ended the stream because the session is gone (expired / password changed elsewhere) → sign in again.
  else if(type==='logout')location.replace('/login');
  else if(type==='down')setServer(false);
  // (Re)connected: job events sent while the link was down are lost → ask for the status of every followed job.
  else if(type==='up'){for(const n in jobWatch)j('/api/images/job?name='+encodeURIComponent(n)).then(r=>showJob(n,r.status)).catch(()=>{});}
}
const serverEvents=()=>sharedStream('broom-events','/api/events',['ping','job','res'],onServerEvent,20000);

let started=false;
function startApp(){
  if(started)return; started=true;
  loadMe();
  serverEvents();
  setInterval(()=>{if(lastPing&&Date.now()-lastPing>12000)setServer(false);},3000);
  if(location.pathname!=='/'+pageFromPath())history.replaceState(null,'','/'+pageFromPath());
  showPage(pageFromPath());
  // Every page shows the online count in the sidebar: keep it fresh everywhere (the Machines table redraws too).
  if(pageFromPath()!=='machines')loadStatus().catch(()=>{});
  setInterval(()=>{if(!document.hidden)loadStatus().catch(()=>{});},15000);
  loadNotices();setInterval(()=>{if(!document.hidden)loadNotices();},20000);
}
startApp();
