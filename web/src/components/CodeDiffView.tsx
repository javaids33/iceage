import React from 'react';

interface CodeDiffViewProps {
  diffText?: string | null;
  emptyText?: string;
}

export const CodeDiffView: React.FC<CodeDiffViewProps> = ({
  diffText,
  emptyText = 'No code differences.',
}) => {
  if (!diffText || !diffText.trim()) {
    return <div className="text-muted text-sm">{emptyText}</div>;
  }

  const lines = diffText.split('\n');
  return (
    <div className="diff-view" data-testid="code-diff-view">
      {lines.map((line, i) => {
        let cls = 'diff-line';
        if (line.startsWith('@@')) cls += ' hunk';
        else if (line.startsWith('+') && !line.startsWith('+++')) cls += ' add';
        else if (line.startsWith('-') && !line.startsWith('---')) cls += ' del';
        return (
          <div key={i} className={cls}>
            {line || ' '}
          </div>
        );
      })}
    </div>
  );
};
