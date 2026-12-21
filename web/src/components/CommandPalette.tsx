import React, { useEffect, useMemo, useRef, useState } from 'react';
import { Search } from 'lucide-react';

export interface PaletteCommand {
  id: string;
  label: string;
  group: string;
  hint?: string;
  icon?: React.ReactNode;
  keywords?: string;
  run: () => void | Promise<void>;
}

interface CommandPaletteProps {
  open: boolean;
  onClose: () => void;
  commands: PaletteCommand[];
}

function score(cmd: PaletteCommand, q: string): number {
  if (!q) return 1;
  const hay = `${cmd.label} ${cmd.group} ${cmd.keywords ?? ''}`.toLowerCase();
  const needle = q.toLowerCase().trim();
  if (hay.startsWith(needle)) return 3;
  if (cmd.label.toLowerCase().includes(needle)) return 2;
  // all words present
  const words = needle.split(/\s+/).filter(Boolean);
  if (words.every((w) => hay.includes(w))) return 1;
  return 0;
}

/** Ctrl/Cmd+K palette: jump to tabs and run common actions. */
export const CommandPalette: React.FC<CommandPaletteProps> = ({ open, onClose, commands }) => {
  const [query, setQuery] = useState('');
  const [active, setActive] = useState(0);
  const inputRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (open) {
      setQuery('');
      setActive(0);
      // autoFocus covers the first paint; this covers a palette that was already mounted.
      const raf = window.requestAnimationFrame(() => inputRef.current?.focus());
      return () => window.cancelAnimationFrame(raf);
    }
    return undefined;
  }, [open]);

  const filtered = useMemo(
    () =>
      commands
        .map((c, i) => ({ c, s: score(c, query), i }))
        .filter((x) => x.s > 0)
        .sort((a, b) => b.s - a.s || a.i - b.i)
        .map((x) => x.c)
        .slice(0, 40),
    [commands, query]
  );

  useEffect(() => {
    setActive(0);
  }, [query]);

  useEffect(() => {
    const el = listRef.current?.querySelector<HTMLElement>(`[data-idx="${active}"]`);
    el?.scrollIntoView({ block: 'nearest' });
  }, [active]);

  if (!open) return null;

  const runAt = (idx: number) => {
    const cmd = filtered[idx];
    if (!cmd) return;
    onClose();
    void cmd.run();
  };

  return (
    <div className="palette-backdrop" onClick={onClose} data-testid="command-palette">
      <div
        className="palette-card"
        role="dialog"
        aria-modal="true"
        aria-label="Command palette"
        onClick={(e) => e.stopPropagation()}
      >
        <div style={{ position: 'relative' }}>
          <Search size={15} style={{ position: 'absolute', left: 14, top: 15, color: 'var(--text-muted)' }} />
          <input
            ref={inputRef}
            autoFocus
            className="palette-input"
            style={{ paddingLeft: 38 }}
            placeholder="Jump to a tab, table or action…"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'ArrowDown') {
                e.preventDefault();
                setActive((a) => Math.min(filtered.length - 1, a + 1));
              } else if (e.key === 'ArrowUp') {
                e.preventDefault();
                setActive((a) => Math.max(0, a - 1));
              } else if (e.key === 'Enter') {
                e.preventDefault();
                runAt(active);
              } else if (e.key === 'Escape') {
                e.preventDefault();
                onClose();
              }
            }}
            aria-label="Search commands"
          />
        </div>
        <div className="palette-list" ref={listRef} role="listbox">
          {filtered.length === 0 ? (
            <div className="state-box">No matching commands.</div>
          ) : (
            filtered.map((c, i) => (
              <button
                key={c.id}
                type="button"
                data-idx={i}
                role="option"
                aria-selected={i === active}
                className={`palette-item ${i === active ? 'active' : ''}`}
                onMouseEnter={() => setActive(i)}
                onClick={() => runAt(i)}
              >
                {c.icon}
                <span>{c.label}</span>
                {c.hint && <span className="text-muted text-sm mono">{c.hint}</span>}
                <span className="palette-group">{c.group}</span>
              </button>
            ))
          )}
        </div>
      </div>
    </div>
  );
};
