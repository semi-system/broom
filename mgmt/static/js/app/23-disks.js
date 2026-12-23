// ---- Disks page: the order in which each kind of data goes to the disks (volumes.rs, priority lists) ----
// (the page is read after the dictionary is in, so these titles are already in the reader's language)
const PRIO_KINDS=[['image',_t('images','Hybrid')],['games',_t('iscsi_disks_2','iSCSI disks')],
  ['golden',_t('diskless_goldens','Diskless goldens')],['writeback',_t('machines_writeback',"Machines' writeback")],
  ['iso',_t('iso_library','ISO library')]];
// A disk's state in a list: not mounted, or what is free on it. (HTML built from escaped parts.)
function prioState(x){
  if(!x||!x.mounted)return `<span class="badge text-bg-danger">${esc(_t('disk_missing','not mounted'))}</span>`;
  if(!x.space)return '';
  return `<span class="mono small text-body-secondary">${esc(_t('free_space','{0} free',[gbs(Math.max(0,x.space.total-x.space.used))]))}</span>`;}
// The select + button that add one more disk to the list of `kind`. (HTML built from escaped parts.)
function prioAddBox(kind,free){
  if(!free.length)return '';
  return `<div class="d-flex gap-2 mt-3" data-owner><select class="form-select form-select-sm w-auto" id="prio_add_${esc(kind)}">${free.map(x=>`<option value="${esc(x.id)}">${esc(x.id)}</option>`).join('')}</select>
    <button class="btn btn-sm btn-outline-primary" ${act('prioAdd',kind)}>${esc(_t('add_disk','Add disk'))}</button></div>`;}
// A card per kind: its disks in order, move / remove, and one more to add. A new item goes to the first with room.
function renderPriority(r){const box=document.getElementById('disk_prio');if(!box)return;
  const byId=Object.fromEntries(r.volumes.map(x=>[x.id,x]));
  box.innerHTML=PRIO_KINDS.map(([kind,title])=>{
    const list=(r.priority||{})[kind]||[];
    const rows=list.map((id,i)=>{const x=byId[id];
      return `<li class="list-group-item d-flex flex-wrap gap-2 align-items-center"><span class="text-body-secondary">${esc(i+1)}.</span><b class="me-auto">${esc(id)}</b>${prioState(x)}
        <span class="btn-group" data-owner><button class="btn btn-sm btn-outline-secondary" ${act('prioMove',kind,i,-1)}${i?'':' disabled'} title="${esc(_t('move_up','Move up'))}">↑</button>
        <button class="btn btn-sm btn-outline-secondary" ${act('prioMove',kind,i,1)}${i<list.length-1?'':' disabled'} title="${esc(_t('move_down','Move down'))}">↓</button>
        <button class="btn btn-sm btn-outline-danger" ${act('prioRemove',kind,i)} title="${esc(_t('remove','Remove'))}">✕</button></span></li>`;}).join('');
    const free=r.volumes.filter(x=>x.mounted&&!list.includes(x.id));
    return `<div class="col-lg-4"><div class="card card-body h-100"><h2 class="h6 text-uppercase text-body-secondary mb-3">${esc(title)}</h2>
      ${list.length?`<ol class="list-group list-group-flush list-unstyled mb-0">${rows}</ol>`:`<div class="small text-body-secondary">${esc(_t('priority_list_empty',"empty: Broom's own folder"))}</div>`}${prioAddBox(kind,free)}</div></div>`;}).join('');}
async function prioSave(kind,ids){try{await j('/api/volumes/priority',mk({kind,ids}));}catch(e){toast(e.message,true);}loadServerDisks();}
const prioIds=kind=>((vols.priority||{})[kind]||[]).slice();
function prioMove(kind,i,d){const l=prioIds(kind);[l[i],l[i+d]]=[l[i+d],l[i]];prioSave(kind,l);}
function prioRemove(kind,i){const l=prioIds(kind);l.splice(i,1);prioSave(kind,l);}
function prioAdd(kind){const s=document.getElementById('prio_add_'+kind);if(s&&s.value)prioSave(kind,[...prioIds(kind),s.value]);}
