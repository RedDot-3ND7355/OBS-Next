/* ---- live keyboard & mouse source (shared by /overlaykbm and /overlaykbm3d) ----
   A page can't read keys or mouse movement while it isn't focused (OBS Browser Sources never are), so the trainer
   sends them: BroadcastChannel "cat-kbm" (same browser) and, with ?user=NAME, the server (OBS / any app).
   The trainer sends cumulative mouse counts + the set of held keys while its tab is focused, about once per frame.
   v33.1: an optional local companion (AimTrainerKbmOverlay.exe) sends global input over ws://127.0.0.1 and wins while connected.
   Mouse deltas are accumulated here and consumed once per animation frame, so a 4 kHz mouse costs nothing extra. */
const KB=(function(){
  const Q=new URLSearchParams(location.search);
  const user=(Q.get("user")||"").trim(),direct=Q.get("direct")==="1",local=Q.get("local")!=="0";
  const wantLocal=(Q.get("source")||"auto").toLowerCase(),debug=Q.get("debug")==="1";
  const S={local:{state:"off",port:null,tries:0,msgs:0,err:null,perm:null},keys:new Set(),b:0,binds:null,connected:false,play:false,mode:direct?"direct":null,sid:null,n:-1,last:0,msgs:0,dup:0,rejected:0,
    dx:0,dy:0,dw:0,tdx:0,tdy:0,tdw:0,pmx:null,pmy:null,pwh:null,user:user||null,changed:true,src:{bc:0,sse:0,poll:0,direct:0}};
  const now=()=>performance.now();
  function apply(m,via){
    if(!m||m.type!=="kbm"||typeof m.sid!=="string"||!Number.isFinite(m.n)){S.rejected++;return}
    if(via!=="local"&&S.local.state==="on"){S.local.ignored=(S.local.ignored||0)+1;return}   // the companion is live: it wins over the trainer relay
    if(user&&m.user&&String(m.user).toLowerCase()!==user.toLowerCase())return;
    if(m.sid===S.sid){if(m.n<=S.n){S.dup++;return}}else{S.sid=m.sid;S.pmx=S.pmy=S.pwh=null}   // new trainer session: no jump from the old counters
    S.n=m.n;S.last=now();S.msgs++;if(via)S.src[via]++;
    const ks=Array.isArray(m.keys)?m.keys.filter(k=>typeof k==="string").slice(0,32):[];
    if(ks.length!==S.keys.size||ks.some(k=>!S.keys.has(k))){S.keys=new Set(ks);S.changed=true}
    if((m.b|0)!==S.b){S.b=m.b|0;S.changed=true}
    if(!!m.play!==S.play){S.play=!!m.play;S.changed=true}
    if(m.binds&&typeof m.binds==="object"){const j=JSON.stringify(m.binds);if(j!==S.bj){S.bj=j;S.binds=m.binds;S.changed=true}}
    if(!S.connected){S.connected=true;S.changed=true}
    if(S.pmx!=null){const dx=m.mx-S.pmx,dy=m.my-S.pmy,dw=m.wh-S.pwh;
      if(Math.abs(dx)<1e5&&Math.abs(dy)<1e5){S.dx+=dx;S.dy+=dy;S.tdx+=Math.abs(dx);S.tdy+=Math.abs(dy)}
      if(Math.abs(dw)<1e3){S.dw+=dw;S.tdw+=Math.abs(dw)}}
    S.pmx=+m.mx||0;S.pmy=+m.my||0;S.pwh=+m.wh||0;
  }
  // accumulated movement since the last call (one call per animation frame)
  function consume(){const o={dx:S.dx,dy:S.dy,dw:S.dw};S.dx=S.dy=S.dw=0;return o}
  // stuck-key safety: the trainer re-sends at least once a second while it is open and listening
  function tick(){const t=now();if(S.mode==="direct"){if(!S.connected){S.connected=true;S.changed=true}return}
    if(S.connected&&t-S.last>6500){S.connected=false;S.play=false;S.keys=new Set();S.b=0;S.changed=true}}
  let bc=null,hello=null;
  if(local&&!direct){try{bc=new BroadcastChannel("cat-kbm");bc.onmessage=e=>{const m=e.data;if(m&&m.type==="kbm"){S.mode=S.mode||"local";apply(m,"bc")}};
    const hi=()=>{try{bc.postMessage({type:"kbm-hello",t:Date.now()})}catch(e){}};hi();hello=setInterval(hi,2500);S.mode=S.mode||"local-wait"}catch(e){}}
  if(user&&!direct&&/^[A-Za-z0-9_]{3,16}$/.test(user)){
    // v33.1: SSE is the fast path; polling is a safety net. Polling runs in parallel until SSE has delivered a "kbm" event, whenever SSE
    // errors, and whenever SSE goes quiet for 1.5 s (a proxy that buffers the stream, a dropped connection). Duplicate states are ignored.
    const U=encodeURIComponent(user);let es=null,pollT=null,sseKbmAt=-1e9,sseOpen=false;
    const polling=()=>pollT!=null;
    const poll=()=>{const gap=sseOpen&&now()-sseKbmAt<1e9?1000:150;   // 150 ms while SSE is not delivering, 1 s as a light safety net otherwise
      fetch("/api/overlay/kbm?user="+U,{cache:"no-store"}).then(r=>r.json()).then(j=>{if(j&&j.kbm){S.lastPoll=now();apply(j.kbm,"poll")}}).catch(()=>{}).finally(()=>{if(polling())pollT=setTimeout(poll,gap)})};
    const startPoll=()=>{if(polling())return;pollT=setTimeout(poll,0);if(S.mode!=="sse")S.mode="poll"};
    const stopPoll=()=>{if(polling()){clearTimeout(pollT);pollT=null}};
    const connect=()=>{
      if(typeof EventSource!=="function"){startPoll();return}
      try{es=new EventSource("/api/overlay/stream?user="+U+"&kbm=1");if(!S.mode)S.mode="sse-connecting";
        es.addEventListener("hello",()=>{sseOpen=true;if(S.mode!=="poll"||!polling())S.mode=S.mode==="poll"?"poll":"sse"});
        es.addEventListener("kbm",e=>{sseKbmAt=now();sseOpen=true;S.mode="sse";try{apply(JSON.parse(e.data),"sse")}catch(er){S.rejected++}});
        es.onerror=()=>{sseOpen=false;startPoll()};
      }catch(e){startPoll()}
    };
    connect();startPoll();
    // keep polling until SSE proves it delivers; afterwards poll only if SSE goes quiet
    setInterval(()=>{if(sseOpen&&now()-sseKbmAt<1500){if(polling()&&S.mode==="sse")stopPoll()}else startPoll()},500);
  }
  if(direct){   // ?direct=1: read this page's own keyboard & mouse (click the page first; handy for testing and OBS "Interact")
    const set=(c,on)=>{if(on?!S.keys.has(c):S.keys.has(c)){if(on)S.keys.add(c);else S.keys.delete(c);S.changed=true}};
    addEventListener("keydown",e=>{set(e.code,true);S.src.direct++;if(!/^F\d/.test(e.code))e.preventDefault()});addEventListener("keyup",e=>set(e.code,false));
    addEventListener("mousedown",e=>{S.b=e.buttons&31;S.changed=true;S.play=true});addEventListener("mouseup",e=>{S.b=e.buttons&31;S.changed=true});
    addEventListener("contextmenu",e=>e.preventDefault());
    addEventListener("mousemove",e=>{S.dx+=e.movementX||0;S.dy+=e.movementY||0;S.tdx+=Math.abs(e.movementX||0);S.tdy+=Math.abs(e.movementY||0)});
    addEventListener("wheel",e=>{S.dw+=e.deltaMode?Math.sign(e.deltaY):e.deltaY/100},{passive:true});
    addEventListener("blur",()=>{S.keys=new Set();S.b=0;S.changed=true});
    S.play=true;
  }
  // ---- v33.1: optional local companion (AimTrainerKbmOverlay.exe) on this PC: global keyboard + mouse over a localhost WebSocket ----
  // Tried when the page is served by the companion itself (http://127.0.0.1:PORT/...), or with ?source=local / auto (default). ?source=trainer disables it.
  // served by the companion itself: loopback host on one of its ports (or ?companion=1 for a custom -port). A local test/dev server on
  // another loopback port is not the companion, so it still tries 17833-17835.
  const loop=/^(127\.0\.0\.1|localhost|\[::1\])$/.test(location.hostname),cport=+(Q.get("port")||0);
  const servedLocal=loop&&(Q.get("companion")==="1"||[17833,17834,17835].includes(+location.port));
  const ports=servedLocal?[cport||+location.port||80]:(cport?[cport]:[17833,17834,17835]);
  let ws=null,pi=0,retryT=null,fails=0;
  function localWanted(){return servedLocal||wantLocal==="local"||wantLocal==="auto"}
  function schedule(ms){clearTimeout(retryT);retryT=setTimeout(connectLocal,ms)}
  function connectLocal(){
    if(!localWanted()||direct||typeof WebSocket!=="function"){S.local.state="off";return}
    if(ws&&(ws.readyState===0||ws.readyState===1))return;
    const port=ports[pi%ports.length];S.local.state="connecting";S.local.port=port;S.local.tries++;
    let sock;try{sock=new WebSocket("ws://127.0.0.1:"+port+"/ws")}catch(e){S.local.state="error";S.local.err=String(e&&e.message||e);schedule(5000);return}
    ws=sock;let opened=false;
    const to=setTimeout(()=>{if(!opened){try{sock.close()}catch(e){}}},2500);
    sock.onopen=()=>{opened=true;clearTimeout(to);fails=0;S.local.state="on";S.local.err=null;S.changed=true;try{sock.send(JSON.stringify({type:"hello",page:location.pathname}))}catch(e){}};
    sock.onmessage=e=>{let m;try{m=JSON.parse(e.data)}catch(er){S.rejected++;return}if(m&&m.type==="kbm"){S.local.msgs++;S.mode="companion";apply(m,"local")}};
    sock.onerror=()=>{};
    sock.onclose=()=>{clearTimeout(to);if(ws!==sock)return;ws=null;const was=S.local.state==="on";
      if(was){S.local.state="lost";S.keys=new Set();S.b=0;S.connected=false;S.changed=true;S.sid=null;schedule(1000);return}
      fails++;pi++;S.local.state="waiting";
      // nothing answered: back off (0.6 s ... 5 s). With ?source=local keep trying at 2 s.
      schedule(wantLocal==="local"?2000:Math.min(5000,600*Math.pow(1.6,Math.min(fails,6))))};
  }
  if(localWanted()&&!direct){connectLocal();
    // a page that was hidden (OBS scene switch) retries at once when shown again
    document.addEventListener("visibilitychange",()=>{if(!document.hidden&&S.local.state!=="on"){fails=0;schedule(50)}})}
  S.debug=debug;
  return {S,apply,consume,tick,user,direct,debug,servedLocal,connectLocal,
    // a short, stable name for what each bound key does (action labels)
    ACT:{forward:"FWD",back:"BACK",left:"LEFT",right:"RIGHT",jump:"JUMP",sprint:"RUN",reload:"RELOAD",pause:"PAUSE",fire:"FIRE",ads:"ADS",wepPrev:"WEP-",wepNext:"WEP+"},
    DEF:{fire:"MouseLeft",ads:"MouseRight",jump:"Space",sprint:"ShiftLeft",pause:"Escape",reload:"KeyR",forward:"KeyW",back:"KeyS",left:"KeyA",right:"KeyD",wepPrev:"Digit1",wepNext:"Digit2"},
    label(code){if(!code)return"";const M={Space:"Space",ShiftLeft:"Shift",ShiftRight:"RShift",ControlLeft:"Ctrl",ControlRight:"RCtrl",AltLeft:"Alt",AltRight:"RAlt",MetaLeft:"Win",Tab:"Tab",CapsLock:"Caps",Escape:"Esc",Backquote:"`",
      Enter:"Enter",Backspace:"Bksp",ArrowUp:"↑",ArrowDown:"↓",ArrowLeft:"←",ArrowRight:"→",MouseLeft:"LMB",MouseRight:"RMB",MouseMiddle:"MMB"};if(M[code])return M[code];
      if(/^Key[A-Z]$/.test(code))return code.slice(3);if(/^Digit\d$/.test(code))return code.slice(5);if(/^Numpad\d$/.test(code))return"N"+code.slice(6);if(/^F\d{1,2}$/.test(code))return code;return code.replace(/^(Left|Right)/,"")},
    // key code -> action name (inverse of the trainer's bindings; falls back to the defaults until the first message arrives)
    actions(){const b=Object.assign({},this.DEF,S.binds||{}),m={};for(const a in b)if(b[a]&&this.ACT[a])(m[b[a]]=m[b[a]]||[]).push(a);return m}};
})();
