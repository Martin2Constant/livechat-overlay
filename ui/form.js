'use strict';
const byId = id => document.getElementById(id);
const send = data => chrome.webview.postMessage(data);
const positions = document.querySelectorAll('[data-position]');
const sliders = [byId('volume'), byId('scale')];
let revision = 0;
function showValue(field) {
    const value = field.value + ' %';
    byId(field.id + '-value').value = value;
    field.setAttribute('aria-valuetext', value);
}
for (const field of sliders) {
    field.oninput = () => {
        showValue(field);
        send({ change: { [field.id]: field.valueAsNumber / 100 }, revision: ++revision });
    };
}
for (const button of positions) {
    button.onclick = () => send({ change: { position: Number(button.dataset.position) }, revision: ++revision });
}
byId('youtube-format').onchange = e => send({ change: { format: e.target.value }, revision: ++revision });
byId('login').onchange = e => send({ login: e.target.checked });
byId('reset').onclick = () => send({ change: 'reset', revision: ++revision });
for (const action of ['preview', 'stop', 'cache']) byId(action).onclick = () => send(action);

chrome.webview.addEventListener('message', ({ data }) => {
    if ('connection' in data) {
        byId('connection').textContent = data.connection;
        byId('connection').classList.toggle('online', data.online);
    }
    if ('login' in data) {
        byId('login').checked = data.login === true;
        byId('login').disabled = data.login === null;
    }
    if ('lastClear' in data) {
        byId('cache-date').textContent = data.lastClear === null
            ? 'Aucun nettoyage enregistré'
            : 'Dernier nettoyage le ' + new Date(data.lastClear).toLocaleString('fr-FR', { dateStyle: 'short', timeStyle: 'short' });
    }
    if ('status' in data) {
        if (byId('status').textContent !== data.status) byId('status').textContent = data.status;
        byId('status').classList.toggle('error', !!data.error);
    }
    if (!data.settings || data.revision < revision) return;
    const s = data.settings;
    for (const field of sliders) {
        field.value = Math.round(s[field.id] * 100);
        showValue(field);
    }
    byId('youtube-format').value = s.youtubeFormat;
    for (const button of positions) {
        button.setAttribute('aria-pressed', Number(button.dataset.position) === s.positionIndex);
    }
    const [y, x] = data.corner.split(' ');
    byId('sample').style.cssText = 'inset:auto;' + y + ':12px;' + x + ':12px;text-align:' + x +
        ';transform-origin:' + data.corner + ';transform:scale(' + s.scale + ')';
    for (const id of ['controls', 'stop', 'preview', 'reset', 'cache']) byId(id).disabled = false;
});
send('ready');
