import React, { useState, useEffect, useMemo } from 'react';
import { ChevronRight } from 'lucide-react';

function getPathBase(raw) {
  if (!raw || typeof raw !== 'string') return '';
  const cleaned = raw.split('#')[0].replace(/:[\d,-]+$/, '').replace(/[\\/]+$/, '');
  const parts = cleaned.split(/[\\/]/);
  return parts[parts.length - 1] || cleaned;
}

function summarizeToolAction(tc) {
  if (!tc) return '';
  const args = tc.args || {};
  const reason = typeof tc.reason === 'string' ? tc.reason.trim() : '';
  if (reason) return reason;
  const purpose = typeof args.purpose === 'string' ? args.purpose.trim() : '';
  if (purpose) return purpose;

  const tool = String(tc.tool || tc.toolName || tc.name || '').toLowerCase();
  const base = getPathBase(args.path || args.file_path || tc.result?.path || '');

  if (tool === 'read' || tool === 'read_file') return base ? `Reading ${base}` : 'Reading file';
  if (tool === 'edit' || tool === 'edit_file') return base ? `Editing ${base}` : 'Editing file';
  if (tool === 'write' || tool === 'write_file') return base ? `Writing ${base}` : 'Writing file';
  if (tool === 'delete_file') return base ? `Removing ${base}` : 'Removing file';
  if (tool === 'grep' || tool === 'grep_search') {
    const q = String(args.pattern || args.query || '').trim();
    return q ? `Searching ${q.length > 32 ? `${q.slice(0, 32)}…` : q}` : 'Searching codebase';
  }
  if (tool === 'find' || tool === 'glob' || tool === 'find_files' || tool === 'ls' || tool === 'list_dir') {
    return base ? `Inspecting ${base}` : 'Scanning workspace files';
  }
  if (tool === 'bash' || tool === 'run_command') {
    const cmd = String(args.command || args.cmd || '').trim().split(/\s+/).slice(0, 3).join(' ');
    return cmd ? `Running ${cmd.length > 36 ? `${cmd.slice(0, 36)}…` : cmd}` : 'Running command';
  }
  if (tool === 'task' || tool === 'swarm' || tool === 'workpool') {
    return args.description ? String(args.description).trim() : 'Coordinating subagents';
  }
  if (tool === 'todo' || tool === 'todo_write') return 'Updating task checklist';
  if (tool === 'web_search' || tool === 'search_web') return 'Searching web';
  if (tool === 'fetch' || tool === 'read_url') return 'Fetching URL';
  return tool ? `Running ${tool}` : 'Working...';
}

function extractActiveTodoLabel(msg) {
  const timeline = Array.isArray(msg?.timeline) ? msg.timeline : [];
  for (let i = timeline.length - 1; i >= 0; i -= 1) {
    const tc = timeline[i]?.toolCall;
    const name = String(tc?.tool || '').toLowerCase();
    if (name !== 'todo' && name !== 'todo_write') continue;
    const rawText = typeof tc?.result?.content === 'string' ? tc.result.content : '';
    for (const line of rawText.split('\n')) {
      if (/\(in[\s_-]?progress\)/i.test(line) || /^\s*-\s*\[[~•▸]\]/.test(line)) {
        const cleaned = line
          .replace(/^\s*-\s*\[[^\]]+\]\s*/, '')
          .replace(/\s*\(in[\s_-]?progress\)\s*$/i, '')
          .trim();
        if (cleaned) return cleaned;
      }
    }
    const phases = Array.isArray(tc?.result?.details?.phases)
      ? tc.result.details.phases
      : Array.isArray(tc?.result?.phases)
      ? tc.result.phases
      : Array.isArray(tc?.args?.list)
      ? tc.args.list
      : null;
    if (phases) {
      for (const ph of phases) {
        for (const t of ph.tasks || ph.items || []) {
          const st = String(t?.status || '').toLowerCase();
          const rawLabel = typeof t === 'string' ? t : t?.content || t?.title || t?.task || '';
          if (st === 'in_progress' || /\(in[\s_-]?progress\)$/i.test(rawLabel)) {
            return rawLabel.replace(/\s*\(in[\s_-]?progress\)\s*$/i, '').trim();
          }
        }
      }
    }
  }
  return '';
}

function extractThoughtHeadline(msg) {
  const timeline = Array.isArray(msg?.timeline) ? msg.timeline : [];
  for (let i = timeline.length - 1; i >= 0; i -= 1) {
    const item = timeline[i];
    if (item?.kind === 'thought' && typeof item.thought === 'string' && item.thought.trim()) {
      const lines = item.thought
        .split('\n')
        .map((l) => l.trim())
        .filter(Boolean);
      for (let j = lines.length - 1; j >= 0; j -= 1) {
        const bold = lines[j].match(/^\*\*(.+?)\*\*$/);
        if (bold?.[1]) return bold[1].trim();
      }
      const firstLine = lines[lines.length - 1].replace(/^#+\s*/, '').replace(/\*\*/g, '');
      if (firstLine) {
        return firstLine.length > 76 ? `${firstLine.slice(0, 76)}…` : firstLine;
      }
    }
  }
  return '';
}

function formatCompactElapsed(ms) {
  const totalSec = Math.max(0, Math.floor(ms / 1000));
  const mins = Math.floor(totalSec / 60);
  const secs = totalSec % 60;
  if (mins === 0) return `${secs}s`;
  return `${mins}m ${secs}s`;
}

export default function ThinkingIndicator({ msg = null, model = 'orion::orion', reasoningTier = 'medium' }) {
  const [nowMs, setNowMs] = useState(() => Date.now());
  const startedAt = msg?.workStartedAt || nowMs;

  useEffect(() => {
    const timer = setInterval(() => setNowMs(Date.now()), 1000);
    return () => clearInterval(timer);
  }, []);

  const liveLabel = useMemo(() => {
    const timeline = Array.isArray(msg?.timeline) ? msg.timeline : [];
    const toolCalls = Array.isArray(msg?.toolCalls) ? msg.toolCalls : [];

    // 1. Currently executing tool call
    for (let i = timeline.length - 1; i >= 0; i -= 1) {
      const tc = timeline[i]?.toolCall;
      if (tc && (tc.status === 'running' || tc.status === 'waiting_approval' || tc.status === 'waiting_choice')) {
        const text = summarizeToolAction(tc);
        if (text) return text;
      }
    }
    for (let i = toolCalls.length - 1; i >= 0; i -= 1) {
      const tc = toolCalls[i];
      if (tc && (tc.status === 'running' || tc.status === 'waiting_approval' || tc.status === 'waiting_choice')) {
        const text = summarizeToolAction(tc);
        if (text) return text;
      }
    }

    // 2. Active in-progress todo item
    const todoLabel = extractActiveTodoLabel(msg);
    if (todoLabel) return todoLabel;

    // 3. Latest reasoning/thought headline
    const thoughtLabel = extractThoughtHeadline(msg);
    if (thoughtLabel) return thoughtLabel;

    // 4. Most recent completed tool call context
    for (let i = timeline.length - 1; i >= 0; i -= 1) {
      const tc = timeline[i]?.toolCall;
      if (tc) {
        const text = summarizeToolAction(tc);
        if (text) return text;
      }
    }

    // 5. Initial state before first event arrives
    const cleanModel = (typeof model === 'string' && model.includes('::') ? model.split('::')[1] : model || '').toLowerCase();
    if (cleanModel.startsWith('agnes')) return 'Menyiapkan respons...';
    if (reasoningTier === 'max' || reasoningTier === 'xhigh' || reasoningTier === 'high') {
      return 'Thinking...';
    }
    return 'Working...';
  }, [msg, model, reasoningTier]);

  const elapsedLabel = formatCompactElapsed(Math.max(0, nowMs - startedAt));

  return (
    <div className="ag-live-activity-footer" role="status" aria-live="polite">
      <span className="ag-live-activity-dots" aria-hidden="true">
        <span />
        <span />
        <span />
        <span />
      </span>
      <span className="ag-live-activity-label">{liveLabel}</span>
      <span className="ag-live-activity-timer">{elapsedLabel}</span>
      <ChevronRight size={13} className="ag-live-activity-chevron" aria-hidden="true" />
    </div>
  );
}
