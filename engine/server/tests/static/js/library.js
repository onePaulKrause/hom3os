// a Library-style page script, served by the app from its static folder
const importInput = document.getElementById('bundle-import-input');
const ingestInput = document.getElementById('ingest-input');
document.getElementById('ingest-btn').addEventListener('click', () => ingestInput.click());
importInput.addEventListener('change', async () => {
  const fd = new FormData();
  fd.append('bundle', importInput.files[0]);
  const r = await fetch('/api/library/import', { method: 'POST', body: fd });
  location.href = '/library';
});
ingestInput.onchange = async function () {
  const fd = new FormData();
  fd.append('file', ingestInput.files[0]);
  await fetch('/api/library/ingest', { method: 'POST', body: fd });
};
