(function () {
  "use strict";

  const DIAS = ["DOMINGO", "SEGUNDA-FEIRA", "TERÇA-FEIRA", "QUARTA-FEIRA", "QUINTA-FEIRA", "SEXTA-FEIRA", "SÁBADO"];
  const MESES = ["JANEIRO", "FEVEREIRO", "MARÇO", "ABRIL", "MAIO", "JUNHO", "JULHO", "AGOSTO", "SETEMBRO", "OUTUBRO", "NOVEMBRO", "DEZEMBRO"];

  const clockEl = document.getElementById("clock");
  const dateEl = document.getElementById("date");
  const form = document.getElementById("search-form");
  const input = document.getElementById("q");
  const hint = document.getElementById("hint");

  function pad(n) { return n < 10 ? "0" + n : "" + n; }

  let clockTimer = 0;
  function tick() {
    const now = new Date();
    const hhmm = pad(now.getHours()) + ":" + pad(now.getMinutes());
    if (clockEl.textContent !== hhmm) clockEl.textContent = hhmm;
    const dateText = DIAS[now.getDay()] + " · " + now.getDate() + " DE " + MESES[now.getMonth()];
    if (dateEl.textContent !== dateText) dateEl.textContent = dateText;
    /* acorda só na virada do minuto (menos CPU/RAM em idle que setInterval 1s) */
    const delay = 60000 - (now.getSeconds() * 1000 + now.getMilliseconds()) + 25;
    clockTimer = setTimeout(tick, delay);
  }
  document.addEventListener("visibilitychange", function () {
    if (!document.hidden && clockTimer) {
      clearTimeout(clockTimer);
      tick();
    }
  });
  tick();

  function focusSearch(e) {
    if (e && (e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k") {
      e.preventDefault();
      input.focus();
      input.select();
    } else if (e && e.key === "/" && document.activeElement !== input) {
      e.preventDefault();
      input.focus();
    }
  }
  window.addEventListener("keydown", focusSearch);

  input.addEventListener("focus", function () { hint.textContent = "Enter"; });
  input.addEventListener("blur", function () { hint.textContent = "Ctrl K"; });

  function looksLikeUrl(text) {
    if (/\s/.test(text)) return false;
    return /^[a-z][a-z0-9+.-]*:\/\//i.test(text) ||
           /^localhost(:\d+)?(\/|$)/i.test(text) ||
           /^[^\s/]+\.[a-z]{2,}(:\d+)?(\/.*)?$/i.test(text);
  }

  form.addEventListener("submit", function (e) {
    const text = input.value.trim();
    if (!text) { e.preventDefault(); return; }
    if (looksLikeUrl(text)) {
      e.preventDefault();
      let url = text;
      if (!/^[a-z][a-z0-9+.-]*:\/\//i.test(url)) url = "https://" + url;
      window.location.href = url;
    }
  });

  /* digitar direto na nova aba foca a busca */
  window.addEventListener("keydown", function (e) {
    if (document.activeElement === input) return;
    if (e.ctrlKey || e.metaKey || e.altKey) return;
    if (e.key.length === 1 && e.key !== " " && !e.key.startsWith("F")) {
      input.focus();
    }
  });
})();
