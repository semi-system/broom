// ---- driver packages (drivers.rs): .zip of an extracted driver folder → installed into base by broom-done ----
async function loadDrivers(){
  const [rows]=await Promise.all([j('/api/drivers'),loadGroupNames()]);
  document.querySelector('#drivers tbody').innerHTML=rows.map(d=>
    `<tr><td>${esc(d.name)}${d.net?' <span class="badge text-bg-info" title="'+esc(_t('network_card_driver_also_goes_to_windows','network-card driver: also goes to Windows PE and into a golden for Add hardware'))+'">'+esc(_t('network_card_2','network card'))+'</span>':''}</td><td class="mono">${gbs(d.size)}</td>
       <td class="mono" title="${esc(d.hwids.slice(0,40).join('\n'))}${d.hwids.length>40?'\n…':''}">${d.hwids.length}</td>
       <td class="mono" style="white-space:normal">${d.machines.length?esc(d.machines.join(', ')):'—'}</td>
       <td><input class="form-check-input" type="checkbox" id="drv_all_${d.id}" ${d.all_machines?'checked':''}></td>
       <td><div class="d-flex flex-wrap gap-3 small" id="drv_grp_${d.id}" role="group" aria-label="Groups of ${esc(d.name)}"></div></td>
       <td><div class="d-flex gap-1"><button class="btn btn-sm btn-outline-secondary" ${act('saveDrvTargets',d.id)}>${esc(_t('save','Save'))}</button>
         <button class="btn btn-sm btn-outline-danger" ${act('delDriver',d.id,d.name)}>${esc(_t('delete','Delete'))}</button></div></td></tr>`).join('')
    || '<tr><td colspan=7 class="mono">'+esc(_t('no_driver_packages_yet','no driver packages yet'))+'</td></tr>';
  for(const d of rows)grpBoxes('drv_grp_'+d.id,d.groups);
}
async function uploadDriver(){
  const f=document.getElementById('drv_file').files[0],msg=document.getElementById('drv_msg');
  const name=v('drv_name')||(f?f.name.replace(/\.zip$/i,'').replace(/[^A-Za-z0-9_-]/g,'-'):'');
  if(!f){toast(_t('choose_the_zip_of_an_extracted_driver_fo','Choose the .zip of an extracted driver folder'),true);return;}
  try{const r=await uploadFiles('/api/drivers',name,[f],document.getElementById('drv_prog'),msg);
    say(msg,' ✓ '+name+': '+r.infs+' .inf, '+r.hwids+' '+_t('hardware_ids_2','hardware IDs'));loadDrivers();}
  catch(e){say(msg,' ✗ '+e.message);}
}
// Common network cards: the server fetches the signed drivers from Microsoft's Update Catalog into the library.
async function nicDrivers(){
  const b=document.getElementById('drv_nic'),msg=document.getElementById('drv_nic_msg');
  if(!await sure(_t('nic_drivers_sure','Download the common network-card drivers? PCs that boot from their SSD and have one of these cards install the driver at their next boot, with one extra restart.')))return;
  b.disabled=true;say(msg,'⏳ '+_t('downloading_from_microsoft','downloading from Microsoft…'));
  try{const r=await j('/api/drivers/nic-common',{method:'POST'});say(msg,'✓ '+r.packages.join(', ')+r.failed.map(f=>' ✗ '+f).join(''));loadDrivers();}
  catch(e){say(msg,'✗ '+e.message);}
  b.disabled=false;}
async function saveDrvTargets(id){
  const all_machines=document.getElementById('drv_all_'+id).checked, groups=grpTicked('drv_grp_'+id).join(',');
  try{await j('/api/drivers/targets',mk({id,all_machines,groups}));loadDrivers();}catch(e){toast(e.message,true)}}
async function delDriver(id,name){if(!await sure(_t('delete_driver_package','Delete driver package "')+name+_t('machines_that_had_it_rebuild_their_base','"? Machines that had it rebuild their base on the next boot.')))return;
  try{await j('/api/drivers/delete',mk({id}));loadDrivers();}catch(e){toast(e.message,true)}}

