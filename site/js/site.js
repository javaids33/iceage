/* IceAge launch site: nav, copy button, hero snow, release walkthrough. No dependencies. */
(function () {
  "use strict";

  var reduceMotion = window.matchMedia("(prefers-reduced-motion: reduce)");

  /* ---------- Mobile nav ---------- */
  var toggle = document.querySelector(".nav-toggle");
  var nav = document.getElementById("site-nav");
  if (toggle && nav) {
    toggle.addEventListener("click", function () {
      var open = toggle.getAttribute("aria-expanded") === "true";
      toggle.setAttribute("aria-expanded", String(!open));
      nav.classList.toggle("is-open", !open);
    });
    nav.addEventListener("click", function (e) {
      if (e.target.closest("a")) {
        toggle.setAttribute("aria-expanded", "false");
        nav.classList.remove("is-open");
      }
    });
    document.addEventListener("keydown", function (e) {
      if (e.key === "Escape" && nav.classList.contains("is-open")) {
        toggle.setAttribute("aria-expanded", "false");
        nav.classList.remove("is-open");
        toggle.focus();
      }
    });
  }

  /* ---------- Copy buttons ---------- */
  document.querySelectorAll("[data-copy]").forEach(function (btn) {
    var status = btn.parentElement.querySelector(".copy__status");
    btn.addEventListener("click", function () {
      var src = document.querySelector(btn.getAttribute("data-copy"));
      if (!src) return;
      var text = src.textContent;
      var done = function (ok) {
        btn.textContent = ok ? "Copied" : "Press Ctrl+C";
        if (status) status.textContent = ok ? "Commands copied to the clipboard." : "Copy failed. Select the text and copy it.";
        window.setTimeout(function () { btn.textContent = "Copy"; }, 2000);
      };
      if (navigator.clipboard && window.isSecureContext) {
        navigator.clipboard.writeText(text).then(function () { done(true); }, function () { done(fallbackCopy(src)); });
      } else {
        done(fallbackCopy(src));
      }
    });
  });

  function fallbackCopy(el) {
    var range = document.createRange();
    range.selectNodeContents(el);
    var sel = window.getSelection();
    sel.removeAllRanges();
    sel.addRange(range);
    var ok = false;
    try { ok = document.execCommand("copy"); } catch (e) { ok = false; }
    return ok;
  }

  /* ---------- Light / dark theme (js/theme.js applied the saved one before paint) ---------- */
  var themeBtn = document.querySelector(".theme-toggle");
  if (themeBtn) {
    var root = document.documentElement;
    var syncTheme = function () { themeBtn.setAttribute("aria-pressed", String(root.getAttribute("data-theme") === "dark")); };
    themeBtn.addEventListener("click", function () {
      var next = root.getAttribute("data-theme") === "dark" ? "light" : "dark";
      root.setAttribute("data-theme", next);
      try { window.localStorage.setItem("iceage-theme", next); } catch (e) { /* storage blocked: applies for this visit only */ }
      syncTheme();
    });
    syncTheme();
  }

  /* ---------- Hero snow ---------- */
  var hero = document.querySelector(".hero");
  var canvas = document.querySelector(".hero__snow");
  if (hero && canvas && canvas.getContext) {
    var ctx = canvas.getContext("2d");
    var flakes = [];
    var W = 0, H = 0, waterY = 0, running = false, raf = 0, visible = true;

    var measure = function () {
      var dpr = Math.min(window.devicePixelRatio || 1, 2);
      W = hero.clientWidth;
      H = hero.clientHeight;
      canvas.width = Math.round(W * dpr);
      canvas.height = Math.round(H * dpr);
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      var stage = hero.querySelector(".hero__stage");
      var art = hero.querySelector(".hero__art");
      var artTop = art ? art.offsetTop : 0;
      var ratio = art ? art.getBoundingClientRect().height / 560 : 1;
      waterY = (stage ? stage.offsetTop : H * 0.5) + artTop + 260 * ratio;
      var target = Math.min(90, Math.round(W / 16));
      while (flakes.length < target) flakes.push(newFlake(true));
      flakes.length = target;
    };

    var newFlake = function (anywhere) {
      return {
        x: Math.random() * W,
        y: anywhere ? Math.random() * waterY : -6,
        r: 0.6 + Math.random() * 1.9,
        vy: 0.25 + Math.random() * 0.55,
        drift: Math.random() * Math.PI * 2,
        a: 0.35 + Math.random() * 0.5
      };
    };

    var draw = function (step) {
      ctx.clearRect(0, 0, W, H);
      for (var i = 0; i < flakes.length; i++) {
        var f = flakes[i];
        if (step) {
          f.drift += 0.01;
          f.y += f.vy;
          f.x += Math.sin(f.drift) * 0.3;
          if (f.y > waterY || f.x < -10 || f.x > W + 10) { flakes[i] = f = newFlake(false); }
        }
        var fade = Math.max(0, Math.min(1, (waterY - f.y) / 60));
        ctx.globalAlpha = f.a * fade;
        ctx.fillStyle = "#eaf7ff";
        ctx.beginPath();
        ctx.arc(f.x, f.y, f.r, 0, Math.PI * 2);
        ctx.fill();
      }
      ctx.globalAlpha = 1;
    };

    var loop = function () {
      draw(true);
      raf = window.requestAnimationFrame(loop);
    };
    var start = function () {
      if (running || reduceMotion.matches || !visible || document.hidden) return;
      running = true;
      raf = window.requestAnimationFrame(loop);
    };
    var stop = function () {
      running = false;
      window.cancelAnimationFrame(raf);
    };
    var refresh = function () {
      stop();
      measure();
      if (reduceMotion.matches) { draw(false); } else { start(); }
    };

    if ("IntersectionObserver" in window) {
      new IntersectionObserver(function (entries) {
        visible = entries[0].isIntersecting;
        if (visible) start(); else stop();
      }).observe(hero);
    }
    document.addEventListener("visibilitychange", function () { if (document.hidden) stop(); else start(); });
    var resizeTimer = 0;
    window.addEventListener("resize", function () {
      window.clearTimeout(resizeTimer);
      resizeTimer = window.setTimeout(refresh, 150);
    });
    if (reduceMotion.addEventListener) reduceMotion.addEventListener("change", refresh);
    window.addEventListener("load", refresh);
    refresh();
  }

  /* ---------- Hero live mock: four scenes that cycle, pausable ---------- */
  var mock = document.getElementById("mock");
  if (mock) {
    var mTabs = Array.prototype.slice.call(mock.querySelectorAll(".mock__tab"));
    var panes = Array.prototype.slice.call(mock.querySelectorAll(".pane"));
    var mPath = mock.querySelector(".mock__path");
    var pauseBtn = mock.querySelector(".mock__pause");
    var scene = 0, userPaused = false, onScreen = true;

    var show = function (n) {
      scene = n;
      mTabs.forEach(function (t, i) {
        t.classList.remove("is-active");
        t.classList.toggle("is-done", i < n);
        if (i === n) t.setAttribute("aria-current", "true"); else t.removeAttribute("aria-current");
      });
      panes.forEach(function (p) { p.classList.remove("is-active"); });
      void mock.offsetWidth; // restart the CSS animations even when the same scene is shown again
      mTabs[n].classList.add("is-active");
      panes[n].classList.add("is-active");
      if (mPath) mPath.textContent = mTabs[n].getAttribute("data-path");
    };

    var sync = function () {
      mock.classList.toggle("is-paused", userPaused || !onScreen || document.hidden);
    };

    mTabs.forEach(function (t, i) {
      t.addEventListener("click", function () { show(i); });
      // the progress segment finishing is what moves to the next scene
      t.querySelector(".mock__seg i").addEventListener("animationend", function () {
        if (t.classList.contains("is-active") && !reduceMotion.matches) show((i + 1) % mTabs.length);
      });
    });

    if (pauseBtn) {
      pauseBtn.addEventListener("click", function () {
        userPaused = !userPaused;
        pauseBtn.setAttribute("aria-pressed", String(userPaused));
        pauseBtn.setAttribute("aria-label", userPaused ? "Play animation" : "Pause animation");
        sync();
      });
    }
    if ("IntersectionObserver" in window) {
      new IntersectionObserver(function (entries) {
        onScreen = entries[0].isIntersecting;
        sync();
      }).observe(mock);
    }
    document.addEventListener("visibilitychange", sync);
    sync();
  }

  /* ---------- Tour videos: open in a large dialog ---------- */
  var lb = document.getElementById("tour-lightbox");
  if (lb && typeof lb.showModal === "function") {
    var lbVideo = lb.querySelector(".lightbox__video");
    var lbTitle = lb.querySelector(".lightbox__title");
    var lbClose = lb.querySelector(".lightbox__close");
    var lbTrigger = null;

    var openLightbox = function (video, title, trigger) {
      lbTrigger = trigger;
      lbTitle.textContent = title;
      lbVideo.poster = video.getAttribute("poster") || "";
      Array.prototype.forEach.call(video.querySelectorAll("source, track"), function (n) {
        lbVideo.appendChild(n.cloneNode(true));
      });
      lbVideo.load();
      document.documentElement.classList.add("has-lightbox");
      lb.showModal();
      lbClose.focus();
      var playing = lbVideo.play();
      if (playing && typeof playing.catch === "function") playing.catch(function () {});
    };

    lbClose.addEventListener("click", function () { lb.close(); });
    // Keep Tab inside the dialog: the guards at either end send focus round to the other end,
    // so Tab still walks through the video's own controls on the way.
    Array.prototype.forEach.call(lb.querySelectorAll(".lightbox__guard"), function (g) {
      g.addEventListener("focus", function () {
        if (g.getAttribute("data-guard") === "end") lbClose.focus(); else lbVideo.focus();
      });
    });
    // A click on the backdrop lands on the dialog itself; the content sits in .lightbox__inner.
    lb.addEventListener("click", function (e) { if (e.target === lb) lb.close(); });
    // Esc fires "cancel" and then closes the dialog natively.
    lb.addEventListener("close", function () {
      lbVideo.pause();
      while (lbVideo.firstChild) lbVideo.removeChild(lbVideo.firstChild);
      lbVideo.removeAttribute("poster");
      lbVideo.load();
      document.documentElement.classList.remove("has-lightbox");
      if (lbTrigger) lbTrigger.focus();
      lbTrigger = null;
    });

    Array.prototype.forEach.call(document.querySelectorAll(".tour__thumb"), function (thumb) {
      var video = thumb.querySelector("video");
      var card = thumb.closest(".tour");
      var heading = card ? card.querySelector("h4") : null;
      if (!video || !heading) return;
      var title = heading.textContent.trim();
      // The poster becomes a button that opens the large view; the small inline player goes away.
      video.controls = false;
      video.tabIndex = -1;
      video.setAttribute("aria-hidden", "true");
      var btn = document.createElement("button");
      btn.type = "button";
      btn.className = "tour__expand";
      btn.setAttribute("aria-haspopup", "dialog");
      btn.innerHTML = '<span class="tour__play" aria-hidden="true"></span><span class="tour__expand-chip">Expand<span class="visually-hidden"> video: ' + title.replace(/[<>&"]/g, "") + "</span></span>";
      btn.addEventListener("click", function () { openLightbox(video, title, btn); });
      thumb.appendChild(btn);
    });
  }

  /* ---------- Release walkthrough ---------- */
  var tabs = Array.prototype.slice.call(document.querySelectorAll('.walk__tabs [role="tab"]'));
  var panel = document.getElementById("walk-panel");
  var graph = document.querySelector(".refgraph");
  if (!tabs.length || !panel || !graph) return;

  var SNAPS = {
    "7725": { caption: "v1: day, orders, revenue" },
    "8162": { caption: "v2: adds avg_order_value" },
    "0507": { caption: "NULL revenue", bad: true }
  };
  var EDGES = [["7725", "8162"], ["7725", "0507"]];
  var ORDER = ["main", "view", "tag", "lts", "feat", "hot"];
  var REFS = {
    main: { label: "main", cls: "ref--main" },
    view: { label: "v1-lts view", cls: "ref--view", badge: ["v1 columns", "view"] },
    tag: { label: "release_v1_0", cls: "ref--tag" },
    lts: { label: "lts_v1" },
    feat: { label: "feat_v2_enrichment", badge: ["PR #1 ready", "ready"] },
    hot: { label: "hotfix_bad_nulls", badge: ["PR #2 blocked", "blocked"] }
  };

  var seeded = { main: "7725", tag: "7725", lts: "7725", feat: "8162", hot: "0507" };
  var merged = { main: "8162", tag: "7725", lts: "7725", hot: "0507" };
  var withView = { main: "8162", view: "8162", tag: "7725", lts: "7725", hot: "0507" };

  var STEPS = [
    {
      title: "Seed a table with branches",
      text: "One command creates mart.orders_revenue at v1, with a release tag and an LTS branch. Two more branches are built from v1 and each writes its own snapshot. Readers of main see neither.",
      refs: seeded, hi: [],
      out: [
        "$ iceage demo seed-multibranch",
        "",
        "branch main                -> 7725   v1.0.0: day, orders, revenue",
        "tag    release_v1_0        -> 7725   the v1.0.0 release",
        "branch lts_v1              -> 7725   what the v1-lts channel promises",
        "branch feat_v2_enrichment  -> 8162   v2.0.0: adds avg_order_value",
        "branch hotfix_bad_nulls    -> 0507   writes NULL revenue on purpose",
        "",
        "PR #1  READY    feat_v2_enrichment   approvals: [release-reviewer]",
        "PR #2  BLOCKED  hotfix_bad_nulls     not_null(revenue) failed"
      ]
    },
    {
      title: "Review before anything moves",
      text: "PR #1 shows the code diff from 1.0.0 to 2.0.0, a schema diff (avg_order_value added, not breaking) and a row diff. The hotfix failed its not_null(revenue) gate on its own branch, so the bad rows exist only there. The author also cannot approve their own pull request.",
      refs: seeded, hi: ["feat", "hot"],
      out: [
        "$ curl -X POST .../api/prs/<id>/approve -d '{\"approver\": \"iceage-release-bot\"}'",
        "",
        "403 self-approval forbidden: PR #1 author 'iceage-release-bot' cannot approve",
        "    their own PR (require_independent_approver is enabled)"
      ]
    },
    {
      title: "Merge, and see what is refused",
      text: "The hotfix merge is refused by its guardrail. PR #1 merges as a fast-forward: main moves to snapshot 8162 and no data file is copied. The v1 tag and the LTS branch stay on 7725, so the exact v1 table is still queryable.",
      refs: merged, hi: ["main"],
      out: [
        "$ iceage pr merge 2",
        "PR #2: GUARDRAIL_BLOCKED quality gates failed: mart.orders_revenue: not_null(revenue)",
        "",
        "$ iceage pr merge 1",
        "branch main                -> 8162   moved from 7725 (fast-forward)",
        "tag    release_v1_0        -> 7725",
        "branch lts_v1              -> 7725",
        "branch hotfix_bad_nulls    -> 0507   still quarantined"
      ]
    },
    {
      title: "Keep the v1 dashboard working",
      text: "main now has four columns. A backport refreshes the v1-lts view from v2-current with only the columns v1 promised, taken from the schema at lts_v1. The CFO's Looker dashboard gets fresh rows in the shape it expects, and nobody edits it.",
      refs: withView, hi: ["view", "lts"],
      out: [
        "$ iceage channels backport <v1-lts channel id>",
        "main table schema   : day, orders, revenue, avg_order_value",
        "v1-lts view columns : day, orders, revenue",
        "view SQL            : SELECT `day`, `orders`, `revenue` FROM mart.orders_revenue",
        "",
        "columns: day, orders, revenue",
        "2026-12-18  2  400.0",
        "2026-12-19  2  600.0",
        "2026-12-20  2  1000.0"
      ]
    },
    {
      title: "Save the deployment to a git branch",
      text: "Catalogs, storage routes, guardrails, workflows, channels, role bindings and public keys export as YAML to a branch. Secrets become placeholders. A dry-run import into an empty instance shows what a restore would change.",
      refs: withView, hi: [],
      out: [
        "$ iceage gitops export --repo gitops-demo-repo --branch deploy/prod",
        "$ git -C gitops-demo-repo worktree add ../restore deploy/prod",
        "$ iceage gitops import --dir ../restore --dry-run",
        "create=3 update=0 unchanged=7"
      ]
    },
    {
      title: "Check the audit trail",
      text: "Every state-changing call in this run is on a SHA-256 hash chain, including the approval, merge and fast-forward that were refused, each with its reason.",
      refs: withView, hi: [],
      out: [
        "SUCCESS  channel.backport      200",
        "SUCCESS  pr.merge              200",
        "DENIED   pr.merge              422   hotfix: not_null(revenue) failed",
        "DENIED   branch.fast_forward   409   hotfix_bad_nulls belongs to open PR #2",
        "DENIED   pr.approve            403   author tried to approve their own PR",
        "SUCCESS  demo.seed_multibranch 200"
      ]
    }
  ];

  /* Two layouts: a wide one, and a vertical one for narrow containers. Units are viewBox units. */
  var LAYOUTS = {
    wide: {
      w: 640, h: 340,
      nodes: { "7725": [110, 190], "8162": [330, 96], "0507": [330, 262] },
      label: { "7725": "above", "8162": "above-right", "0507": "below" },
      pills: function (snap, i) {
        var n = this.nodes[snap];
        if (snap === "7725") return [n[0] - 70, n[1] + 36 + i * 30];
        return [n[0] + 24, n[1] + i * 30];
      },
      edge: function (a, b) {
        return "M" + a[0] + "," + a[1] + " C" + (a[0] + 110) + "," + a[1] + " " + (b[0] - 110) + "," + b[1] + " " + b[0] + "," + b[1];
      }
    },
    narrow: {
      w: 340, h: 420,
      nodes: { "7725": [34, 36], "8162": [34, 190], "0507": [34, 344] },
      label: { "7725": "right", "8162": "right", "0507": "right" },
      pills: function (snap, i) {
        var n = this.nodes[snap];
        return [n[0] + 26, n[1] + 40 + i * 29];
      },
      edge: function (a, b) {
        if (b[1] - a[1] > 200) {
          return "M" + a[0] + "," + a[1] + " C" + (a[0] - 26) + "," + (a[1] + 80) + " " + (b[0] - 26) + "," + (b[1] - 80) + " " + b[0] + "," + b[1];
        }
        return "M" + a[0] + "," + a[1] + " L" + b[0] + "," + b[1];
      }
    }
  };

  var svg = graph.querySelector(".refgraph__edges");
  var layer = graph.querySelector(".refgraph__layer");
  var SVGNS = "http://www.w3.org/2000/svg";
  var snapEls = {}, labelEls = {}, refEls = {}, pathEls = [];
  var current = 0, layoutName = "";

  Object.keys(SNAPS).forEach(function (id) {
    var s = document.createElement("span");
    s.className = "snap" + (SNAPS[id].bad ? " snap--bad" : "");
    layer.appendChild(s);
    snapEls[id] = s;
    var l = document.createElement("span");
    l.className = "snap__label";
    l.innerHTML = id + "<small>" + SNAPS[id].caption + "</small>";
    layer.appendChild(l);
    labelEls[id] = l;
  });
  EDGES.forEach(function () {
    var p = document.createElementNS(SVGNS, "path");
    svg.appendChild(p);
    pathEls.push(p);
  });
  ORDER.forEach(function (key) {
    var r = REFS[key];
    var el = document.createElement("span");
    el.className = "ref ref--gone" + (r.cls ? " " + r.cls : "");
    el.appendChild(document.createTextNode(r.label));
    if (r.badge) {
      var b = document.createElement("span");
      b.className = "ref__badge ref__badge--" + r.badge[1];
      b.textContent = r.badge[0];
      el.appendChild(b);
    }
    layer.appendChild(el);
    refEls[key] = el;
  });

  var pct = function (v, total) { return (v / total * 100) + "%"; };

  function placeStatic(L) {
    svg.setAttribute("viewBox", "0 0 " + L.w + " " + L.h);
    svg.setAttribute("preserveAspectRatio", "none");
    graph.style.aspectRatio = L.w + " / " + L.h;
    EDGES.forEach(function (e, i) {
      pathEls[i].setAttribute("d", L.edge(L.nodes[e[0]], L.nodes[e[1]]));
      pathEls[i].setAttribute("vector-effect", "non-scaling-stroke");
    });
    Object.keys(SNAPS).forEach(function (id) {
      var n = L.nodes[id];
      snapEls[id].style.left = pct(n[0], L.w);
      snapEls[id].style.top = pct(n[1], L.h);
      var lab = labelEls[id];
      lab.style.left = pct(n[0], L.w);
      lab.style.top = pct(n[1], L.h);
      var mode = L.label[id];
      lab.style.textAlign = mode === "right" || mode === "above-right" ? "left" : "center";
      lab.style.transform =
        mode === "above" ? "translate(-50%, calc(-100% - 14px))" :
        mode === "above-right" ? "translate(-22%, calc(-100% - 14px))" :
        mode === "below" ? "translate(-50%, 16px)" :
        "translate(22px, -50%)";
    });
  }

  function render(stepIndex) {
    var L = LAYOUTS[layoutName];
    var step = STEPS[stepIndex];
    var counts = {};
    ORDER.forEach(function (key) {
      var el = refEls[key];
      var snap = step.refs[key];
      if (!snap) {
        el.classList.add("ref--gone");
        return;
      }
      var i = counts[snap] = (counts[snap] === undefined ? 0 : counts[snap] + 1);
      var p = L.pills(snap, i);
      el.style.left = pct(p[0], L.w);
      el.style.top = pct(p[1], L.h);
      el.classList.remove("ref--gone");
      el.classList.toggle("ref--hi", step.hi.indexOf(key) !== -1);
    });

    panel.querySelector(".walk__title").textContent = step.title;
    panel.querySelector(".walk__text").textContent = step.text;
    panel.querySelector(".walk__out").innerHTML = step.out.map(highlight).join("\n");
  }

  function highlight(line) {
    var esc = line.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
    if (esc.indexOf("$ ") === 0) return '<span class="c-dim">' + esc + "</span>";
    return esc
      .replace(/\b(DENIED|BLOCKED|GUARDRAIL_BLOCKED)\b/g, '<span class="c-err">$1</span>')
      .replace(/^(403|422|409)\b/, '<span class="c-err">$1</span>')
      .replace(/\b(SUCCESS|READY)\b/g, '<span class="c-ok">$1</span>');
  }

  function chooseLayout() {
    var name = graph.clientWidth < 540 ? "narrow" : "wide";
    if (name === layoutName) return;
    layoutName = name;
    // Jump without animating when the layout itself changes.
    graph.classList.add("is-relayout");
    ORDER.forEach(function (k) { refEls[k].style.transition = "none"; });
    placeStatic(LAYOUTS[name]);
    render(current);
    void graph.offsetWidth;
    ORDER.forEach(function (k) { refEls[k].style.transition = ""; });
  }

  function select(i, focus) {
    current = i;
    tabs.forEach(function (t, j) {
      var on = j === i;
      t.setAttribute("aria-selected", String(on));
      t.tabIndex = on ? 0 : -1;
    });
    panel.setAttribute("aria-labelledby", tabs[i].id);
    if (focus) tabs[i].focus();
    render(i);
  }

  tabs.forEach(function (t, i) {
    t.addEventListener("click", function () { select(i, false); });
    t.addEventListener("keydown", function (e) {
      var next = null;
      if (e.key === "ArrowRight" || e.key === "ArrowDown") next = (i + 1) % tabs.length;
      else if (e.key === "ArrowLeft" || e.key === "ArrowUp") next = (i - 1 + tabs.length) % tabs.length;
      else if (e.key === "Home") next = 0;
      else if (e.key === "End") next = tabs.length - 1;
      if (next !== null) { e.preventDefault(); select(next, true); }
    });
  });

  if ("ResizeObserver" in window) {
    new ResizeObserver(chooseLayout).observe(graph);
  } else {
    window.addEventListener("resize", chooseLayout);
  }
  chooseLayout();
  select(0, false);
})();
