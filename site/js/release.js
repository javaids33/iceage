/* Release 0.2 page: draws the grouped bar chart. No inline styles (CSP): only CSSOM. */
(function () {
  'use strict';

  var plot = document.getElementById('impact-chart');
  var tip = document.getElementById('impact-tip');
  if (!plot || !tip) return;

  var SERIES = [
    { key: 1, name: 'IceAge alone, alerts after merge' },
    { key: 2, name: 'Agent fixes after merge' },
    { key: 3, name: 'Agents work with the producer before merge' }
  ];
  var GROUPS = [
    { name: 'Amounts in cents', short: 'Cents', id: 'S4', values: [11730, 11730, 0] },
    { name: 'One row per event', short: 'Per event', id: 'S5', values: [3074.5, 2350.5, 0] },
    { name: 'EUR payments added', short: 'EUR added', id: 'S6', values: [2915.5, 3005, 0] }
  ];
  var NS = 'http://www.w3.org/2000/svg';
  var fmt = function (v) {
    return v.toLocaleString('en-US', { maximumFractionDigits: 1 });
  };

  function el(name, attrs, text) {
    var n = document.createElementNS(NS, name);
    for (var k in attrs) n.setAttribute(k, attrs[k]);
    if (text != null) n.textContent = text;
    return n;
  }

  // A bar with 4px rounded top corners, square on the baseline.
  function barPath(x, y, w, h) {
    var r = Math.min(4, w / 2, h);
    return 'M' + x + ',' + (y + h) +
      'V' + (y + r) +
      'Q' + x + ',' + y + ' ' + (x + r) + ',' + y +
      'H' + (x + w - r) +
      'Q' + (x + w) + ',' + y + ' ' + (x + w) + ',' + (y + r) +
      'V' + (y + h) + 'Z';
  }

  function hideTip() {
    tip.hidden = true;
    plot.classList.remove('is-hovering');
    var act = plot.querySelectorAll('.is-active');
    for (var i = 0; i < act.length; i++) act[i].classList.remove('is-active');
  }

  function showTip(evt, bar, g, s) {
    plot.classList.add('is-hovering');
    bar.classList.add('is-active');
    var v = g.values[s];
    tip.textContent = '';
    var b = document.createElement('b');
    b.textContent = g.name + ' (' + g.id + ')';
    tip.appendChild(b);
    tip.appendChild(document.createTextNode(SERIES[s].name + ': ' +
      (v === 0 ? '0, no wrong data published' : fmt(v) + ' row-minutes')));
    tip.hidden = false;
    var fig = plot.parentNode.getBoundingClientRect();
    var x = evt.clientX - fig.left + 14;
    var y = evt.clientY - fig.top + 14;
    var maxX = fig.width - tip.offsetWidth - 8;
    tip.style.left = Math.max(8, Math.min(x, maxX)) + 'px';
    tip.style.top = y + 'px';
  }

  function draw() {
    var W = Math.max(300, plot.clientWidth);
    var narrow = W < 560;
    var H = narrow ? 280 : 320;
    var m = { top: 26, right: 8, bottom: narrow ? 46 : 40, left: narrow ? 44 : 56 };
    var iw = W - m.left - m.right;
    var ih = H - m.top - m.bottom;
    var max = 12000;
    var ticks = [0, 3000, 6000, 9000, 12000];
    var yOf = function (v) { return m.top + ih - (v / max) * ih; };

    var svg = el('svg', { viewBox: '0 0 ' + W + ' ' + H, width: W, height: H, 'aria-hidden': 'true', focusable: 'false' });

    ticks.forEach(function (t) {
      var y = yOf(t);
      if (t > 0) svg.appendChild(el('line', { class: 'grid', x1: m.left, x2: W - m.right, y1: y, y2: y }));
      svg.appendChild(el('text', { class: 'tick', x: m.left - 8, y: y + 4, 'text-anchor': 'end' },
        t >= 1000 ? (t / 1000) + 'k' : String(t)));
    });

    var groupW = iw / GROUPS.length;
    var pad = groupW * (narrow ? 0.14 : 0.2);
    var gap = 2;
    var barW = (groupW - 2 * pad - gap * (SERIES.length - 1)) / SERIES.length;

    GROUPS.forEach(function (g, gi) {
      var gx = m.left + gi * groupW + pad;
      var prev = null;
      SERIES.forEach(function (s, si) {
        var v = g.values[si];
        var x = gx + si * (barW + gap);
        var y = yOf(v);
        var h = m.top + ih - y;
        var bar;
        if (v > 0) {
          bar = el('path', { class: 'bar bar--' + s.key, d: barPath(x, y, barW, h) });
        } else {
          // Zero: a thin mark on the baseline, so the bar is visibly there and visibly empty.
          bar = el('rect', { class: 'bar bar--' + s.key, x: x, y: m.top + ih - 3, width: barW, height: 3, rx: 1 });
        }
        svg.appendChild(bar);
        var label = narrow && v >= 1000 ? (Math.round(v / 100) / 10) + 'k' : fmt(v);
        var lx = x + barW / 2;
        var ly = (v > 0 ? y : m.top + ih - 3) - 6;
        var half = label.length * 3.6;
        // Lift a label that would sit on top of its neighbour's.
        if (prev && lx - half < prev.right + 2 && Math.abs(ly - prev.y) < 14) ly = prev.y - 14;
        prev = { right: lx + half, y: ly };
        svg.appendChild(el('text', {
          class: 'val' + (v === 0 ? ' val--zero' : ''), x: lx, y: ly, 'text-anchor': 'middle'
        }, label));

        // Hit target: the whole column, taller and wider than the mark.
        var hit = el('rect', { class: 'hit', x: x - gap / 2, y: m.top, width: barW + gap, height: ih });
        hit.addEventListener('mousemove', function (e) { hideTip(); showTip(e, bar, g, si); });
        hit.addEventListener('mouseleave', hideTip);
        svg.appendChild(hit);
      });
      svg.appendChild(el('text', {
        class: 'cat', x: m.left + gi * groupW + groupW / 2, y: m.top + ih + 22, 'text-anchor': 'middle'
      }, narrow ? g.short : g.name));
      svg.appendChild(el('text', {
        class: 'tick', x: m.left + gi * groupW + groupW / 2, y: m.top + ih + (narrow ? 38 : 36), 'text-anchor': 'middle'
      }, g.id));
    });

    svg.appendChild(el('line', { class: 'baseline', x1: m.left, x2: W - m.right, y1: m.top + ih, y2: m.top + ih }));

    plot.textContent = '';
    plot.appendChild(svg);
  }

  draw();
  var pending = 0;
  window.addEventListener('resize', function () {
    if (pending) cancelAnimationFrame(pending);
    pending = requestAnimationFrame(function () { pending = 0; hideTip(); draw(); });
  });
})();
