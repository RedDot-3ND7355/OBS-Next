/* V33-KBMOV-BEGIN */
/* v33 / v33.1: live keyboard & mouse feed for the stream overlays /overlaykbm and /overlaykbm3d.
   While this tab is open and focused the trainer tracks the held keys, mouse buttons, wheel and mouse counts (cheap: a Set and a few additions per
   event, summed once per frame, so a 4 kHz mouse costs nothing extra) and publishes them only while an overlay is listening:
   BroadcastChannel "cat-kbm" for overlays in the same browser, and POST /api/overlay/kbm (signed in) for OBS and other apps, ~25/s.
   v33.1: no longer limited to drills (a browser only sees input while its tab is focused; for other apps use the local companion). */
(function(){
if(window.V33)return;
const V=window.V33={ver:"v33.1",ready:false,sid:"k"+Date.now().toString(36)+Math.random().toString(36).slice(2,7),lastHello:-1e9,hellos:0,sentBc:0,sentSrv:0,frames:0,last:null};
const $id=id=>document.getElementById(id);
const st=V.st={keys:new Set(),b:0,mx:0,my:0,wh:0,n:0};
const srv=V.srv={listeners:0,seen:-1e9,busy:false,t:-1e9,pause:0,posts:0,errs:0,err:null};
const on=()=>S.kbmOv!==false;
// v33.1: live whenever the trainer tab is open, visible and focused (menus included), not only in a drill
const playing=()=>{try{return document.visibilityState!=="hidden"&&(typeof document.hasFocus!=="function"||document.hasFocus())}catch(e){return true}};
const active=()=>on()&&playing();
// never publish what is typed into a password / one-time-code field
const typing=e=>{const t=e.target;return !!t&&t.tagName==="INPUT"&&(t.type==="password"||/one-time-code/.test(t.autocomplete||""))};
let raf=0;
const listening=()=>performance.now()-V.lastHello<9000||srv.listeners>0;
// v33.1: animation frames stop while the tab is not being drawn; a short timer makes sure a pending change still goes out
function kick(){if(raf||!on()||!listening())return;raf=1;let done=false;const run=t=>{if(done)return;done=true;frame(typeof t==="number"?t:performance.now())};requestAnimationFrame(run);setTimeout(()=>run(),20)}
V.kick=kick;
// ---- input capture (capture phase, passive; nothing is sent unless an overlay is listening and this tab is focused) ----
document.addEventListener("keydown",e=>{if(e.repeat||typing(e)||!active())return;if(!st.keys.has(e.code)){st.keys.add(e.code);kick()}},true);
document.addEventListener("keyup",e=>{if(st.keys.delete(e.code))kick()},true);
window.addEventListener("blur",()=>{if(st.keys.size||st.b){st.keys.clear();st.b=0;kick()}});
document.addEventListener("visibilitychange",()=>{if(document.visibilityState==="hidden"&&(st.keys.size||st.b)){st.keys.clear();st.b=0;kick()}else kick()});
window.addEventListener("focus",()=>kick());
document.addEventListener("mousedown",e=>{if(!active())return;const b=e.buttons&31;if(b!==st.b){st.b=b;kick()}},true);
document.addEventListener("mouseup",e=>{const b=e.buttons&31;if(b!==st.b){st.b=b;kick()}},true);
document.addEventListener("mousemove",e=>{if(!active())return;st.mx+=e.movementX||0;st.my+=e.movementY||0;const b=e.buttons&31;if(b!==st.b)st.b=b;kick()},true);
document.addEventListener("wheel",e=>{if(!active())return;st.wh+=e.deltaMode===0?e.deltaY/100:e.deltaMode===1?e.deltaY:e.deltaY*10;kick()},{capture:true,passive:true});
// ---- publishing ----
let bc=null;
try{bc=new BroadcastChannel("cat-kbm");bc.onmessage=e=>{const m=e.data;if(m&&m.type==="kbm-hello"){V.lastHello=performance.now();V.hellos++;L1.t=-1e9;L2.t=-1e9;kick()}}}catch(e){}
const L1={sig:"",mx:0,my:0,wh:0,t:-1e9},L2={sig:"",mx:0,my:0,wh:0,t:-1e9};
const binds=()=>Object.assign({},window.V32&&V32.DEF_KEYS||{},S.kbmKeys||{});
function msg(act){const u=(()=>{try{return(lbStore().session||{}).username||null}catch(e){return null}})();
  return {type:"kbm",sid:V.sid,n:++st.n,keys:[...st.keys],b:st.b,mx:st.mx,my:st.my,wh:Math.round(st.wh*100)/100,play:act,binds:binds(),user:u,ts:Date.now()}}
function changed(L,sig){return sig!==L.sig||st.mx!==L.mx||st.my!==L.my||st.wh!==L.wh}
function mark(L,sig,t){L.sig=sig;L.mx=st.mx;L.my=st.my;L.wh=st.wh;L.t=t}
function post(m,t){
  if(srv.busy||t<srv.pause)return;let s;try{s=lbStore()}catch(e){return}
  if(!(s.session&&s.session.token))return;
  srv.busy=true;srv.t=t;
  s.req("POST","/api/overlay/kbm",m).then(j=>{srv.listeners=(j&&j.listeners)|0;if(srv.listeners>0)srv.seen=performance.now();srv.posts++;srv.err=null;if(srv.listeners>0)kick()})
   .catch(e=>{srv.errs++;srv.err=String(e&&e.message||e);srv.listeners=0;if(e&&(e.status===401||e.status===403))srv.pause=t+60000;else if(e&&e.status===429)srv.pause=t+5000;else srv.pause=t+10000})
   .finally(()=>{srv.busy=false})}
function frame(t){
  if(!on()){raf=0;return}
  const bcOn=t-V.lastHello<9000,srvOn=srv.listeners>0||performance.now()-srv.seen<8000;
  if(!bcOn&&!srvOn)return;
  const act=active();
  if(!act&&(st.keys.size||st.b)){st.keys.clear();st.b=0}
  V.frames++;
  const sig=[...st.keys].sort().join(",")+"|"+st.b+"|"+act+"|"+JSON.stringify(S.kbmKeys||0);
  let m=null;
  if(bcOn&&bc&&(changed(L1,sig)||t-L1.t>1000)){m=msg(act);try{bc.postMessage(m);V.sentBc++;V.last=m}catch(e){}mark(L1,sig,t)}
  if(srvOn&&((changed(L2,sig)&&t-srv.t>=40)||t-L2.t>2000)&&!srv.busy&&t>=srv.pause){post(m||msg(act),t);V.sentSrv++;mark(L2,sig,t)}
  raf=requestAnimationFrame(frame);
}
// OBS probe: while this tab is focused and no overlay is known to be listening, ask the server every couple of seconds (a tiny POST, only signed in).
// The answer carries the listener count, so an OBS overlay that connects later is picked up within ~2 s.
setInterval(()=>{if(!on()||!playing()||srv.listeners>0||performance.now()-srv.seen<8000||performance.now()<srv.pause)return;post(msg(active()),performance.now())},2000);
// server keep-alive while streaming: tell the server we are here even when nothing changes (overlays drop the state after 6.5 s without updates)
setInterval(()=>{if(!on()||srv.listeners<=0&&performance.now()-srv.seen>=8000)return;if(performance.now()-srv.t>1500)post(msg(active()),performance.now())},1000);
// ---- settings ----
function urlBase(){return(S.serverUrl||location.origin).replace(/\/+$/,"")}
function build(){
  const r=$id("v33OvRow");if(!r)return;
  toggleRow(r,[["true","On"],["false","Off"]],String(on()),"k33ov",v=>{S.kbmOv=v==="true";if(typeof saveS==="function")saveS();if(!on()){st.keys.clear();st.b=0}else kick();build()});
  const u=(()=>{try{return(lbStore().session||{}).username||""}catch(e){return""}})(),b=urlBase(),q=u?"?user="+encodeURIComponent(u):"";
  const n=$id("v33OvNote");
  if(n)n.innerHTML=`Shows your keys, mouse buttons and mouse movement on stream while this trainer tab is open and focused. Same browser: just open the overlay. OBS: use <code>${esc(b)}/overlaykbm${esc(q||"?user=YourName")}</code> (or <code>/overlaykbm3d</code>) and stay signed in. For other games and apps use the companion below.`;
  comp(b);
  const row=$id("v33OvBtns");if(!row)return;
  row.innerHTML="";
  const mk=(label,fn)=>{const x=document.createElement("button");x.className="toggle focusable";x.textContent=label;x.onclick=()=>fn(x);row.appendChild(x);return x};
  const copy=(path)=>x=>{const link=b+path+q,old=x.textContent;const done=ok=>{x.textContent=ok?"Copied!":"Copy failed";setTimeout(()=>{x.textContent=old},1400)};
    try{navigator.clipboard.writeText(link).then(()=>done(true),()=>done(false))}catch(e){done(false)}};
  mk("Open 2D overlay",()=>window.open(b+"/overlaykbm?help=1","_blank","noopener"));
  mk("Open 3D overlay",()=>window.open(b+"/overlaykbm3d?help=1","_blank","noopener"));
  mk("Copy 2D link",copy("/overlaykbm"));mk("Copy 3D link",copy("/overlaykbm3d"));
}
// ---- v33.1: companion download + setup steps (inserted once, after the buttons row) ----
function comp(b){
  let box=$id("v33Comp");
  if(!box){const anchor=$id("v33OvBtns");if(!anchor||!anchor.parentElement)return;
    box=document.createElement("div");box.id="v33Comp";box.className="set";box.style.cssText="display:block;margin-top:10px";
    anchor.parentElement.insertAdjacentElement("afterend",box)}
  const L=p=>esc(b+p);
  box.innerHTML=`<div style="font-weight:600;margin-bottom:4px">Companion app for OBS and other games <span class="kbd">(Windows, optional, no install)</span></div>
    <div class="kbd">A browser tab only sees your keyboard and mouse while it is focused. The companion reads them for the whole PC, so the overlay keeps working while you play another game. It runs on your PC only (127.0.0.1), sends key codes, mouse buttons, wheel and movement to the overlay on the same PC, and stores or uploads nothing.</div>
    <div class="row" style="gap:6px;flex-wrap:wrap;margin:8px 0"><a class="toggle focusable" id="v33CompDl" href="${L("/download/AimTrainerKbmOverlay.exe")}" download="AimTrainerKbmOverlay.exe">Download AimTrainerKbmOverlay.exe</a></div>
    <ol class="kbd" style="margin:4px 0 0 18px;padding:0">
      <li>Download the .exe and double-click it. If Windows SmartScreen warns you, choose <b>More info</b> → <b>Run anyway</b>. A small console window opens; keep it open while streaming.</li>
      <li>In OBS add a <b>Browser Source</b> with URL <code>http://127.0.0.1:17833/overlaykbm</code> (3D: <code>http://127.0.0.1:17833/overlaykbm3d</code>). Size about 460 × 260 (3D: 600 × 360).</li>
      <li>Press a few keys: the overlay follows your keyboard and mouse right away, in any app.</li>
    </ol>
    <div class="kbd" style="margin-top:4px">The hosted overlays (<code>/overlaykbm?source=local</code>) can also use the companion. Chrome may ask once to allow access to apps on this device; choose Allow. Options: <code>AimTrainerKbmOverlay.exe -h</code>.</div>`}
V.comp=comp;
V.build=build;
if(typeof syncSettings==="function"){const _sy=syncSettings;syncSettings=function(){const r=_sy.apply(this,arguments);try{build()}catch(e){}return r}}
if(document.readyState==="loading")document.addEventListener("DOMContentLoaded",()=>{try{build()}catch(e){}});else try{build()}catch(e){}
V.ready=true;
})();
/* V33-KBMOV-END */
