'use strict';
const call = (command, args) => window.__TAURI__.core.invoke(command, args);
const $ = selector => document.querySelector(selector);
const COMPONENTS = ['colors', 'designer', 'bambu_studio', 'disk'];
const isDark = matchMedia('(prefers-color-scheme:dark)');

const S = { view: 'apps', settings: null, apps: null, pieces: null, piece: null, images: {}, status: {}, busy: {}, notice: null, update: null };
let T = TEXTS[navigator.language.startsWith('es') ? 'es' : 'en'];

const esc = text => String(text).replace(/[&<>"']/g, c => `&#${c.charCodeAt(0)};`);
const safeColor = color => /^#[0-9a-f]{6}([0-9a-f]{2})?$/i.test(color) ? color : 'var(--trazo)';
const title = (text, sub) => `<h1 title="${esc(text)}">${esc(text)}</h1><p class="sub">${esc(sub)}</p>`;
const names = families => new Intl.ListFormat(document.documentElement.lang).format(families.map(f => T.families[f]));
const button = (text, attrs, primary) => `<button class="b ${primary ? 'p' : ''}" ${attrs}>${esc(text)}</button>`;

function notify(message, detail = '', bad = false) {
  S.notice = { message, detail, bad };
  drawNotice();
}
function notifyProblem(problem) {
  const known = problem && problem.message;
  notify(known ? problem.message : String(problem), known ? problem.remedy : '', true);
}
function drawNotice() {
  const box = $('#aviso'), n = S.notice || question();
  box.hidden = !n;
  if (n) {
    box.className = n.bad ? 'mal' : '';
    box.innerHTML = `<b>${esc(n.message)}</b>${n.detail ? `<p>${esc(n.detail)}</p>` : ''}${S.notice ? `<button class="x" data-do="close" aria-label="${esc(T.close)}">×</button>` : ''}`;
  }
  fit();
}
// Sigue ahí en cualquier sección hasta que la persona elige uno de los botones de abajo.
function question() {
  if (!S.update || !S.update.open) return null;
  const { apps, sessions, stuck } = S.update.open;
  const what = apps.length ? names(apps) : T.session;
  if (stuck) return { message: T.stuck(what), detail: T.stuckNext, bad: true };
  return { message: T.toClose(what), detail: [apps.length && T.beforeClosing, sessions && T.sessionsStay].filter(Boolean).join(' ') };
}

// Mientras dura, el botón dice qué está pasando y no se puede pulsar otra vez.
async function during(key, label, work) {
  if (S.busy[key]) return;
  S.busy[key] = label;
  draw();
  try { await work(); } catch (problem) { notifyProblem(problem); }
  delete S.busy[key];
  draw();
}

const VIEWS = {
  apps() {
    const apps = S.apps || [];
    const ready = apps.filter(a => a.state === 'connected').map(a => T.families[a.family]);
    const rows = apps.map((a, i) => {
      const y = 156 + i * 130, broken = a.state === 'broken';
      const absent = !a.installed && a.state === 'not_connected';
      const text = absent ? T.notInstalled : T[a.state];
      const tone = a.state === 'connected' ? 'ok' : broken ? 'mal' : '';
      const act = a.state === 'connected' ? 'disconnect' : broken ? 'repair' : 'connect';
      const busy = S.busy[a.family];
      const why = broken && a.detail ? ` <button class="enlace" style="padding:0" data-do="why-app" data-id="${a.family}">${esc(T.why)}</button>` : '';
      return `<div class="a" style="left:48px;top:${y - 32}px;width:210px"><div class="nom">${esc(T.families[a.family])}</div><div class="est ${tone}">${esc(text)}${why}</div></div>`
        + (absent ? '' : `<div class="a" style="left:262px;top:${y - 20}px">${button(busy || T[act], `data-do="${act}" data-id="${a.family}" ${busy ? 'disabled' : ''}`, act !== 'disconnect')}</div>`);
    }).join('');
    return title(S.apps ? T.appsTitle(ready) : T.checking, T.appsSub)
      + printer(S.apps ? apps.map(a => a.state) : ['not_connected', 'not_connected', 'not_connected']) + rows
      + `<div class="a est" style="left:48px;top:508px">${esc(T.otherApp)} <button class="enlace" data-do="copy">${esc(T.copy)}</button></div>`;
  },

  pieces() {
    const all = S.pieces;
    if (!all) return title(T.checking, '') + plate();
    if (!all.length) return title(T.noPieces, T.noPiecesSub) + plate() + `<p class="a est" style="left:48px;top:466px">${esc(T.noPiecesNote)}</p>`;
    const p = all.find(x => x.id === S.piece) || all[0];
    const others = all.filter(x => x !== p);
    const size = p.size_mm ? p.size_mm.map((v, i) => `<span><span class="cifra">${millimeters(v)} mm</span> <small>${esc(T.dims[i])}</small></span>`).join('') : '';
    const dots = p.colors.slice(0, 4).map(c => colorDot(safeColor(c))).join('');
    return title(p.name, p === all[0] ? T.lastPiece : T.olderPiece) + plate()
      + (S.images[p.id] ? `<img class="a grande" alt="" src="${S.images[p.id]}" style="left:128px;top:128px;width:384px;height:274px">` : '')
      + `<div class="a datos" style="left:48px;top:462px">${size}<span class="colores">${dots}<span>${esc(T.colors(p.colors.length))}</span></span></div>`
      + `<div class="a" style="left:48px;top:516px;display:flex;gap:12px">${button(T.openBambu, 'data-do="bambu"', true)}${button(T.openFolder, 'data-do="folder"')}</div>`
      + (others.length ? `<div class="a sub" style="left:694px;top:80px">${esc(T.more)}</div><div class="a otras">${others.map(x =>
        `<button class="mini" data-do="piece" data-id="${esc(x.id)}">${smallPlate}${S.images[x.id] ? `<img alt="" src="${S.images[x.id]}">` : '<div class="hueco"></div>'}<span class="nom">${esc(x.name)}</span><span class="est">${x.size_mm ? x.size_mm.map(millimeters).join(' × ') + ' mm' : esc(T.colors(x.colors.length))}</span></button>`).join('')}</div>` : '');
  },

  status() {
    const states = COMPONENTS.map(c => S.status[c] ? S.status[c].ready : null);
    const missing = states.filter(s => s === false).length, waiting = states.includes(null);
    const rows = COMPONENTS.map((c, i) => {
      const y = 196 + i * 96, st = S.status[c], busy = S.busy[c], [name, good] = T.components[c];
      const text = !st ? esc(T.checking) : st.ready ? esc(good)
        : `${esc(T.missing)}. <button class="enlace" style="padding:0" data-do="why" data-id="${c}">${esc(T.why)}</button>`;
      const act = st && !st.ready ? 'fix' : 'check';
      return `<div class="a" style="left:592px;top:${y - 15}px;width:310px"><div class="nom m">${esc(name)}</div><div class="est ${st ? st.ready ? 'ok' : 'mal' : ''}">${text}</div></div>`
        + `<div class="a" style="right:48px;top:${y - 6}px">${button(busy || (act === 'fix' ? T.repair : T.check), `data-do="${act}" data-id="${c}" style="min-width:112px" ${busy || !st ? 'disabled' : ''}`, act === 'fix')}</div>`;
    }).join('');
    const head = waiting && !missing ? title(T.statusWait, T.statusWaitSub) : title(T.statusTitle(missing), missing ? T.statusBad : T.statusOk);
    return head + layers(states) + rows;
  },

  settings() {
    const s = S.settings;
    if (!s) return title(T.checking, '');
    const options = (action, list, current) => `<div class="op">${list.map(([id, text]) =>
      `<button data-do="${action}" data-id="${id}" aria-pressed="${id === current}">${esc(text)}</button>`).join('')}</div>`;
    const block = (y, name, content) => `<div class="a" style="left:590px;top:${y}px;width:450px"><h2 class="nom m" style="margin-bottom:8px">${esc(name)}</h2>${content}</div>`;
    const n = s.filaments;
    return title(T.slots(n), T.slotsSub) + amsUnits(n)
      + `<div class="a" style="left:48px;top:478px;display:flex;gap:14px;align-items:center">${button('−', `data-do="slots" data-id="-1" aria-label="${esc(T.less)}" ${n <= 1 ? 'disabled' : ''}`)}`
      + `<span class="cifra" style="min-width:30px;text-align:center">${n}</span>${button('+', `data-do="slots" data-id="1" aria-label="${esc(T.plus)}" ${n >= s.max_filaments ? 'disabled' : ''}`)}`
      + `<span class="est" style="margin:0">${esc(T.ams(Math.ceil(n / 4)))}</span></div>`
      + block(122, T.language, options('language', [['es', 'Español'], ['en', 'English']], s.language))
      + block(236, T.look, options('theme', [['light', T.light], ['dark', T.dark], ['system', T.system]], s.theme))
      + block(350, T.notices, `<button class="tema" data-do="notices" role="switch" aria-checked="${s.notifications}" style="margin:0;font-size:15px;text-align:left"><span class="pista"></span>${esc(T.noticesText)}</button>`);
  },
};

function millimeters(value) {
  return Number(value.toFixed(1)).toLocaleString(document.documentElement.lang);
}

// Cambiar el contenido con un botón pulsado haría perder ese clic, como al volver a la ventana pulsándolo.
let pressed = false, waiting = false;
document.addEventListener('pointerdown', () => { pressed = true; });
for (const end of ['pointerup', 'pointercancel', 'blur']) addEventListener(end, () => setTimeout(() => {
  pressed = false;
  if (waiting) draw();
}));

function draw() {
  waiting = pressed;
  if (pressed) return;
  document.documentElement.lang = S.settings ? S.settings.language : 'es';
  const focused = document.activeElement && document.activeElement.dataset;
  const key = focused && focused.do && [focused.do, focused.id];
  const list = $('.otras'), scrolled = list ? list.scrollTop : 0;
  $('#nav').innerHTML = Object.entries(T.nav).map(([id, text]) =>
    `<button data-do="view" data-id="${id}" ${id === S.view ? 'aria-current="page"' : ''}>${esc(text)}</button>`).join('');
  const toggle = $('#tema');
  toggle.setAttribute('aria-checked', isDark.matches);
  toggle.setAttribute('aria-label', T.darkTheme);
  toggle.dataset.do = 'toggle';
  for (const b of toggle.querySelectorAll('b')) {
    b.textContent = T[b.dataset.t];
    b.className = (b.dataset.t === 'dark') === isDark.matches ? 'on' : '';
  }
  $('#version').textContent = S.settings ? T.version(S.settings.version) : '';
  $('#ayuda').textContent = T.help;
  drawUpdate();
  $('#main').innerHTML = VIEWS[S.view]();
  if ($('.otras')) $('.otras').scrollTop = scrolled;
  if (key) {
    const same = [...document.querySelectorAll('[data-do]')].filter(b => b.dataset.do === key[0] && b.dataset.id === key[1]);
    // Al conectar, el botón cambia de acción: el foco sigue en el de la misma fila.
    const row = same[0] || [...document.querySelectorAll('main [data-id]')].find(b => b.dataset.id === key[1]);
    if (row) row.focus({ preventScroll: true });
  }
}

const isUpdating = () => S.update && !['new', 'unfinished', 'unsigned', 'ready'].includes(S.update.phase);
const updateButtons = {
  new: () => changesLink() + button(T.updateNow, 'data-do="update"', true),
  unfinished: () => changesLink() + button(T.finish, 'data-do="finish"', true),
  unsigned: () => '',
  // Lejos de donde estaba «Actualizar» y estará «Instalar ahora»: un clic de más no cancela ni instala.
  downloading: () => button(T.cancel, 'data-do="cancel-update"')
    + `<progress max="100" aria-label="${esc(T.downloaded)}"></progress><span class="cuanto" aria-hidden="true"></span>`,
  ready: () => changesLink() + button(T.installNow, 'data-do="install"', true),
  installing: () => '',
  asking: () => button(T.closeAndUpdate, 'data-do="close-apps"', true) + button(T.notNow, 'data-do="not-now"'),
  closing: () => '',
  stuck: () => button(T.retry, 'data-do="install"', true) + button(T.notNow, 'data-do="not-now"'),
};
const changesLink = () => `<button class="enlace" data-do="changes">${esc(T.changes)}</button>`;

function drawUpdate() {
  const search = $('#buscar'), box = $('#nueva div'), u = S.update;
  search.textContent = S.busy.search || T.search;
  // Con `disabled` perdería el foco del teclado mientras busca.
  search.setAttribute('aria-disabled', 'search' in S.busy);
  const text = u ? T.update[u.phase][0](u.version) : '';
  const status = $('#nueva [role=status]');
  if (status.textContent !== text) status.textContent = text;
  const html = u ? updateButtons[u.phase]() : '';
  if (box.drawn !== html) {
    const hadFocus = box.contains(document.activeElement);
    box.innerHTML = box.drawn = html;
    const main = hadFocus && (box.querySelector('.b') || search);
    if (main) main.focus();
  }
  const bar = $('#nueva progress');
  if (bar) {
    bar.value = u.percent;
    bar.nextElementSibling.textContent = (u.percent / 100).toLocaleString(document.documentElement.lang, { style: 'percent' });
  }
}

// Según cuándo se cortó la instalación, los programas que quedan son los nuevos o los de antes.
const firstPhase = () => S.settings.updated === 'unfinished' ? 'unfinished' : 'new';

async function searchUpdate(manual) {
  const found = await call('search_update', { manual });
  const same = found && S.update && found.version === S.update.version && found.installable === (S.update.phase !== 'unsigned');
  if (isUpdating() || same) return;
  S.update = found && { version: found.version, phase: found.installable ? firstPhase() : 'unsigned', percent: 0 };
  drawUpdate();
}

function explainUpdate() {
  if (S.update.open) return ACTIONS.close();
  const [what, next] = T.update[S.update.phase];
  notify(what(S.update.version), next);
}

function changePhase(phase, open = null) {
  Object.assign(S.update, { phase, open });
  drawUpdate();
  drawNotice();
}

async function installUpdate(accepted) {
  S.notice = null;
  changePhase(accepted ? 'closing' : 'installing');
  try {
    const open = await call('install_update', { accepted });
    if (open) changePhase(open.stuck ? 'stuck' : 'asking', open);
  } catch (problem) {
    changePhase(firstPhase());
    notifyProblem(problem);
    const more = await reopenApps();
    if (more.length) notify(problem.message, [problem.remedy, ...more].join(' '), true);
  }
}

// Contesta lo que la persona tiene que saber de las apps que se cerraron, si hay algo.
async function reopenApps() {
  const { missing, sessions } = await call('reopen_apps');
  return [missing.length && T.notReopened(names(missing)), sessions && T.reopenSessions].filter(Boolean);
}

async function watchDownload() {
  while (S.update.phase === 'downloading') {
    S.update.percent = await call('update_progress');
    drawUpdate();
    await new Promise(done => setTimeout(done, 500));
  }
}

async function loadApps() { S.apps = await call('connections'); }

async function loadPieces() {
  S.pieces = await call('recent');
  draw();
  for (const { id } of S.pieces) {
    if (id in S.images) continue;
    S.images[id] = null;
    // Una vista que falta o no se puede leer no impide abrir la pieza: su placa queda vacía.
    try {
      const url = await call('preview', { id });
      S.images[id] = url && await cutOut(url);
    } catch (problem) { console.warn(problem); }
    if (S.view === 'pieces') draw();
  }
}

async function loadComponent(component) {
  S.status[component] = await call('component', { component });
}

function open(view) {
  S.view = view;
  S.notice = null;
  drawNotice();
  draw();
  if (view === 'apps') loadApps().then(draw, notifyProblem);
  if (view === 'pieces') loadPieces().catch(notifyProblem);
  if (view === 'status') for (const c of COMPONENTS) if (!S.status[c]) during(c, T.checking, () => loadComponent(c));
}

async function change(command, args, apply) {
  try { await call(command, args); apply(); } catch (problem) { notifyProblem(problem); }
  draw();
}

function changeConnection(command, family, label, done) {
  return during(family, label, async () => {
    const problems = await call(command, { family });
    await loadApps();
    if (problems.length) notify(problems.map(p => p.message).join(' '), problems.map(p => p.remedy).join(' '), true);
    else notify(done(T.families[family]), T.restart);
  });
}

function explain(component) {
  const st = S.status[component];
  notify(st.problem, st.steps.join(' '), true);
}

const ACTIONS = {
  view: open,
  close() { S.notice = null; drawNotice(); },
  help: () => call('open_help'),
  search: () => isUpdating() ? explainUpdate() : during('search', T.searching, async () => {
    await searchUpdate(true);
    if (S.update) explainUpdate(); else notify(T.upToDate);
  }),
  changes: () => call('open_releases'),
  async update() {
    S.update.percent = 0;
    S.notice = null;
    changePhase('downloading');
    watchDownload().catch(console.warn);
    try {
      changePhase(await call('download_update') ? 'ready' : firstPhase());
    } catch (problem) { changePhase(firstPhase()); throw problem; }
  },
  async finish() {
    await ACTIONS.update();
    if (S.update.phase === 'ready') await installUpdate(false);
  },
  'cancel-update': () => call('cancel_update'),
  install: () => installUpdate(false),
  'close-apps': () => installUpdate(true),
  async 'not-now'() {
    changePhase('ready');
    const more = await reopenApps();
    if (more.length) notify(T.update.ready[0](S.update.version), more.join(' '));
  },
  connect: family => changeConnection('connect', family, T.connecting, T.didConnect),
  repair: family => changeConnection('connect', family, T.repairing, T.didConnect),
  disconnect: family => changeConnection('disconnect', family, T.disconnecting, T.didDisconnect),
  'why-app': family => notify(S.apps.find(a => a.family === family).detail, '', true),
  async copy() { await navigator.clipboard.writeText(await call('connection_data')); notify(T.copied, T.copiedNext); },
  piece(id) { S.piece = id; draw(); },
  bambu: () => call('open_in_bambu', { id: shownPiece() }),
  folder: () => call('open_folder', { id: shownPiece() }),
  why: explain,
  check: c => during(c, T.checking, async () => {
    await loadComponent(c);
    if (S.status[c].ready) notify(T.isFine(T.components[c][0])); else explain(c);
  }),
  fix: c => during(c, T.repairing, async () => {
    await call('repair', { component: c });
    // `setup` repara más de una cosa a la vez.
    await Promise.all(COMPONENTS.map(loadComponent));
  }),
  slots: step => {
    const count = S.settings.filaments + Number(step);
    return change('set_filaments', { count }, () => { S.settings.filaments = count; });
  },
  language: code => change('set_language', { code }, () => { S.settings.language = code; T = TEXTS[code]; S.status = {}; document.documentElement.lang = code; drawNotice(); }),
  theme: theme => change('set_theme', { theme }, () => { S.settings.theme = theme; }),
  toggle: () => ACTIONS.theme(isDark.matches ? 'light' : 'dark'),
  notices() {
    const enabled = !S.settings.notifications;
    return change('set_notifications', { enabled }, () => { S.settings.notifications = enabled; });
  },
};
const shownPiece = () => (S.pieces.find(p => p.id === S.piece) || S.pieces[0]).id;

async function act(action, id) {
  try { await ACTIONS[action](id); } catch (problem) { notifyProblem(problem); }
}
document.addEventListener('click', event => {
  const target = event.target.closest('[data-do]');
  if (target && !target.disabled) act(target.dataset.do, target.dataset.id);
});
document.addEventListener('keydown', event => {
  if (event.key === 'Escape') act(!S.notice && question() ? 'not-now' : 'close');
});
isDark.addEventListener('change', draw);

function fit() {
  const scale = Math.min(innerWidth / 1080, innerHeight / $('#panel').offsetHeight);
  $('#panel').style.transform = `translate(-50%,-50%) scale(${scale})`;
}
addEventListener('resize', fit);

// Al volver de la app de IA puede haber una pieza nueva o una conexión distinta.
addEventListener('focus', () => {
  if (S.view === 'apps' && !Object.keys(S.busy).length) loadApps().then(draw, notifyProblem);
  if (S.view === 'pieces') loadPieces().catch(notifyProblem);
});

async function start() {
  fit();
  draw();
  S.settings = await call('settings');
  T = TEXTS[S.settings.language];
  const { version, updated, warnings } = S.settings;
  // Una versión nueva puede necesitar otros componentes: Estado los comprueba y ofrece repararlos.
  open(updated === 'installed' ? 'status' : 'apps');
  const tell = more => {
    if (updated === null) {
      const all = [...more, ...warnings];
      if (all.length) notify(all.join(' '), '', true);
    } else {
      const [what, next] = T.outcome[updated];
      notify(what(version), [...more, next, ...warnings].join(' '), updated !== 'installed');
    }
  };
  tell([]);
  // Nadie pidió esta búsqueda: si falla, no molesta.
  searchUpdate(false).catch(console.warn);
  const more = await reopenApps();
  if (more.length) tell(more);
}
start().catch(notifyProblem);
