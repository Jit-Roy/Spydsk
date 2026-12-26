let currentUnitFormat: 'adaptive' | 'iec' = 'adaptive';

export function setGlobalUnitFormat(format: 'adaptive' | 'iec') {
  currentUnitFormat = format;
}

export function formatBytes(bytes: number, format?: 'adaptive' | 'iec'): string {
  if (!Number.isFinite(bytes) || bytes < 1) return '0 B';
  const unit = format || currentUnitFormat;
  const k = unit === 'iec' ? 1024 : 1000;
  const sizes =
    unit === 'iec'
      ? ['B', 'KiB', 'MiB', 'GiB', 'TiB', 'PiB']
      : ['B', 'KB', 'MB', 'GB', 'TB', 'PB'];
  if (bytes < k) {
    return `${Math.round(bytes)} B`;
  }
  let i = Math.floor(Math.log(bytes) / Math.log(k));
  if (i + 1 < sizes.length && bytes / Math.pow(k, i) >= k - 1e-9) {
    i += 1;
  }
  if (i >= sizes.length) {
    return `${(bytes / Math.pow(k, sizes.length - 1)).toFixed(2)} ${sizes[sizes.length - 1]}`;
  }
  const val = bytes / Math.pow(k, i);
  return `${val < 10 ? val.toFixed(2) : val.toFixed(1)} ${sizes[i]}`;
}

export function formatDate(timestampSec: number): string {
  if (!timestampSec) return '-';
  const d = new Date(timestampSec * 1000);
  return d.toLocaleDateString(undefined, {
    year: 'numeric',
    month: 'short',
    day: 'numeric',
    hour: '2-digit',
    minute: '2-digit',
  });
}

export function handleHorizontalToolbarWheel(e: {
  currentTarget: HTMLElement;
  deltaY: number;
  deltaX: number;
}) {
  const el = e.currentTarget;
  if (el.scrollWidth <= el.clientWidth) return;
  if (Math.abs(e.deltaY) > Math.abs(e.deltaX) && e.deltaY !== 0) {
    el.scrollLeft += e.deltaY;
  }
}

export function normalizeDriveKey(path: string): string {
  const cleaned = path.trim().replace(/\//g, '\\').replace(/\\+$/, '').toLowerCase();
  return cleaned.length === 2 && cleaned.endsWith(':') ? `${cleaned}\\` : cleaned;
}

export function isEditableEventTarget(target: EventTarget | null): boolean {
  const el = target as HTMLElement | null;
  if (!el) return false;
  const tag = el.tagName;
  return (
    tag === 'INPUT' ||
    tag === 'TEXTAREA' ||
    tag === 'SELECT' ||
    el.isContentEditable
  );
}

export function normalizeProtectedPathInput(raw: string): string {
  const cleaned = (raw || '').trim().replace(/\//g, '\\').replace(/\\+$/, '');
  if (cleaned.length === 2 && cleaned.endsWith(':')) {
    return `${cleaned}\\`;
  }
  return cleaned;
}

export function isPathProtectedByRules(
  itemPath: string,
  itemName: string | undefined,
  protectedPaths: string[] | undefined
): boolean {
  if (!protectedPaths || protectedPaths.length === 0) return false;
  const norm = normalizeProtectedPathInput(itemPath).toLowerCase();
  const normNoRoot = norm.replace(/\\+$/, '');
  const normName = (itemName || normNoRoot.substring(normNoRoot.lastIndexOf('\\') + 1)).toLowerCase().trim();
  const segments = normNoRoot.split('\\');

  return protectedPaths.some((raw) => {
    const pNorm = normalizeProtectedPathInput(raw).toLowerCase();
    if (!pNorm) return false;
    if (pNorm.endsWith('\\')) {
      return norm === pNorm || norm.startsWith(pNorm);
    }
    // Full/relative paths with separators match exact prefix only; bare names match folder/file names
    if (pNorm.includes('\\') || pNorm.includes(':')) {
      return norm === pNorm || norm.startsWith(pNorm + '\\');
    }
    return normName === pNorm || segments.includes(pNorm);
  });
}

export function handleKeyboardActivate(
  e: { key: string; preventDefault: () => void; stopPropagation: () => void },
  action?: () => void
) {
  if (!action) return;
  if (e.key === 'Enter' || e.key === ' ') {
    e.preventDefault();
    e.stopPropagation();
    action();
  }
}
