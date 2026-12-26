import React, { useState, useMemo, useEffect, useRef } from 'react';
import { invoke } from '@tauri-apps/api/core';
import {
  Globe,
  Trash2,
  Loader2,
  CheckCircle2,
  AlertTriangle,
  Archive,
  User,
  Power,
  X,
  Database,
  RefreshCw,
} from 'lucide-react';
import {
  BrowserCacheScanResult,
  BrowserCacheTarget,
  BrowserOriginHog,
  CategoryChildItem,
} from '../types';
import { formatBytes, handleHorizontalToolbarWheel } from '../utils';
import { FolderCard } from './FolderCard';

interface BrowserCacheViewProps {
  result: BrowserCacheScanResult | null;
  isScanning: boolean;
  isAnyScanBusy: boolean;
  retentionDays: number;
  onChangeRetentionDays: (days: number) => void;
  onStartScan: () => void;
  selectedTargetIds: { [id: string]: boolean };
  onToggleTarget: (target: BrowserCacheTarget) => void;
  onSetTargetIds: (ids: string[], selected: boolean) => void;
  selectedOriginPaths: { [path: string]: boolean };
  onToggleOrigin: (path: string) => void;
  onClearOrigins: () => void;
  isPurging: boolean;
  isCompressing: boolean;
  closingBrowserId: string | null;
  purgeResultMsg: string | null;
  onPurgeSelectedTargets: (paths: string[]) => void;
  onPurgeSelectedOrigins: (paths: string[]) => void;
  onCompressPaths: (paths: string[]) => void;
  onCloseBrowser: (browserId: string) => void;
  protectedPaths?: string[];
}

type BrowserCacheStage = 'safe' | 'caution' | 'origins' | 'site_data' | 'profiles';

export const BrowserCacheView: React.FC<BrowserCacheViewProps> = ({
  result,
  isScanning,
  isAnyScanBusy,
  retentionDays,
  onChangeRetentionDays,
  onStartScan,
  selectedTargetIds,
  onToggleTarget,
  onSetTargetIds,
  selectedOriginPaths,
  onToggleOrigin,
  onClearOrigins,
  isPurging,
  isCompressing,
  closingBrowserId,
  purgeResultMsg,
  onPurgeSelectedTargets,
  onPurgeSelectedOrigins,
  onCompressPaths,
  onCloseBrowser,
  protectedPaths,
}) => {
  const [activeStage, setActiveStage] = useState<BrowserCacheStage>('safe');
  const [browserFilter, setBrowserFilter] = useState<string>('all');
  const [profileFilter, setProfileFilter] = useState<{
    browserId: string;
    profileDir: string;
    label: string;
  } | null>(null);
  const [expandedTargets, setExpandedTargets] = useState<{ [id: string]: boolean }>({});
  const [targetChildren, setTargetChildren] = useState<{ [id: string]: CategoryChildItem[] }>({});
  const [loadingTargets, setLoadingTargets] = useState<{ [id: string]: boolean }>({});
  const latestResultRef = useRef(result);
  latestResultRef.current = result;

  useEffect(() => {
    setExpandedTargets({});
    setTargetChildren({});
    setLoadingTargets({});
  }, [result]);

  const toggleExpandTarget = async (target: BrowserCacheTarget) => {
    const nextState = !expandedTargets[target.id];
    setExpandedTargets((prev) => ({ ...prev, [target.id]: nextState }));
    if (nextState && !targetChildren[target.id] && target.paths.length > 0) {
      const resultSnapshot = latestResultRef.current;
      setLoadingTargets((prev) => ({ ...prev, [target.id]: true }));
      try {
        const batches = await Promise.all(
          target.paths.map((p) =>
            invoke<CategoryChildItem[]>('list_category_children', {
              path: p,
              protectedPaths,
            }).catch(() => [])
          )
        );
        if (latestResultRef.current !== resultSnapshot) return;
        const merged = batches
          .flat()
          .sort((a, b) => b.size_bytes - a.size_bytes)
          .slice(0, 60);
        setTargetChildren((prev) => ({ ...prev, [target.id]: merged }));
      } finally {
        if (latestResultRef.current === resultSnapshot) {
          setLoadingTargets((prev) => ({ ...prev, [target.id]: false }));
        }
      }
    }
  };

  const getDisplaySize = (t: BrowserCacheTarget) =>
    retentionDays > 0 ? t.eligible_size_bytes : t.size_bytes;

  const getDisplayFiles = (t: BrowserCacheTarget) =>
    retentionDays > 0 ? t.eligible_file_count : t.file_count;

  const shortBrowserName = (browserId: string) => {
    switch (browserId) {
      case 'chrome':
        return 'Chrome';
      case 'edge':
        return 'Edge';
      case 'brave':
        return 'Brave';
      default:
        return 'Chrome Beta';
    }
  };

  const visibleBrowsers = useMemo(() => {
    if (!result) return [];
    if (browserFilter === 'all') return result.browsers;
    return result.browsers.filter((b) => b.browser_id === browserFilter);
  }, [result, browserFilter]);

  const filteredTargets = useMemo(() => {
    if (!result) return [];
    return result.targets.filter((t) => {
      if (browserFilter !== 'all' && t.browser_id !== browserFilter) return false;
      if (
        profileFilter &&
        (t.browser_id !== profileFilter.browserId || t.profile_dir !== profileFilter.profileDir)
      ) {
        return false;
      }
      return true;
    });
  }, [result, browserFilter, profileFilter]);

  const safeTargets = useMemo(
    () => filteredTargets.filter((t) => t.tier === 'safe'),
    [filteredTargets]
  );

  const cautionTargets = useMemo(
    () => filteredTargets.filter((t) => t.tier === 'caution'),
    [filteredTargets]
  );

  const siteDataTargets = useMemo(
    () => filteredTargets.filter((t) => t.tier === 'site_data'),
    [filteredTargets]
  );

  const filteredOrigins = useMemo(() => {
    if (!result) return [];
    return result.origin_hogs.filter((h) => {
      if (browserFilter !== 'all' && h.browser_id !== browserFilter) return false;
      if (
        profileFilter &&
        (h.browser_id !== profileFilter.browserId || h.profile_dir !== profileFilter.profileDir)
      ) {
        return false;
      }
      return true;
    });
  }, [result, browserFilter, profileFilter]);

  const allProfiles = useMemo(() => {
    if (!result) return [];
    return visibleBrowsers
      .flatMap((b) =>
        b.profiles.map((p) => ({
          ...p,
          browserShortName: shortBrowserName(b.browser_id),
        }))
      )
      .sort((a, b) => b.total_bytes - a.total_bytes);
  }, [result, visibleBrowsers]);

  const targetMetrics = useMemo(() => {
    let bytes = 0;
    let count = 0;
    const paths: string[] = [];
    for (const t of filteredTargets) {
      if (selectedTargetIds[t.id] && t.can_delete) {
        const sz = getDisplaySize(t);
        if (sz > 0) {
          bytes += sz;
          count += 1;
          paths.push(...t.paths);
        }
      }
    }
    return { selectedBytes: bytes, selectedCount: count, selectedPaths: paths };
  }, [filteredTargets, selectedTargetIds, retentionDays]);

  const originMetrics = useMemo(() => {
    let bytes = 0;
    let count = 0;
    const paths: string[] = [];
    for (const h of filteredOrigins) {
      if (selectedOriginPaths[h.path]) {
        bytes += h.size_bytes;
        count += 1;
        paths.push(h.path);
      }
    }
    return { selectedBytes: bytes, selectedCount: count, selectedPaths: paths };
  }, [filteredOrigins, selectedOriginPaths]);

  const isOriginsStage = activeStage === 'origins';
  const activeSelectedBytes = isOriginsStage
    ? originMetrics.selectedBytes
    : targetMetrics.selectedBytes;
  const activeSelectedCount = isOriginsStage
    ? originMetrics.selectedCount
    : targetMetrics.selectedCount;
  const activeSelectedPaths = isOriginsStage
    ? originMetrics.selectedPaths
    : targetMetrics.selectedPaths;

  const runningBrowsers = useMemo(() => {
    return visibleBrowsers.filter((b) => b.running_process_count > 0);
  }, [visibleBrowsers]);

  const formatLastActive = (unixSecs: number): string => {
    if (!unixSecs) return 'Unknown activity';
    const diffDays = Math.floor((Date.now() / 1000 - unixSecs) / 86400);
    if (diffDays <= 0) return 'Active today';
    if (diffDays === 1) return 'Active yesterday';
    return `${diffDays}d ago`;
  };

  if (isScanning && result === null) {
    return (
      <div className="tool-view-container">
        <div className="tool-view-content">
          <div className="tool-hero-box">
            <div className="tool-hero-icon">
              <Loader2 size={30} className="spin-icon" />
            </div>
            <h2 className="tool-hero-title">Scanning Browser Caches &amp; Profiles</h2>
            <p className="tool-hero-desc">
              Inspecting Chrome, Edge, and Brave User Data across all profiles, Service Worker
              CacheStorage, V8 Code Cache, GPU shaders, and component archives...
            </p>
          </div>
        </div>
      </div>
    );
  }

  if (result === null) {
    return (
      <div className="tool-view-container">
        <div className="tool-view-content">
          <div className="tool-hero-box">
            <div className="tool-hero-icon">
              <Globe size={30} />
            </div>
            <h2 className="tool-hero-title">Chrome &amp; Browser Cache Cleaner</h2>
            <p className="tool-hero-desc">
              Safely inspect and clean HTTP caches, V8 code caches, Service Worker CacheStorage,
              GPU shaders, and component archives across all browser profiles while protecting
              cookies and logins.
            </p>
            {purgeResultMsg && (
              <div
                className="clean-success-banner"
                style={{ marginBottom: 14, borderColor: '#ef4444', color: '#fca5a5' }}
              >
                <AlertTriangle size={15} />
                <span>{purgeResultMsg}</span>
              </div>
            )}
            <button
              type="button"
              className="canvas-hero-btn-filled"
              disabled={isScanning || isAnyScanBusy}
              onClick={onStartScan}
            >
              <Globe size={16} />
              <span>Scan Browser Caches</span>
            </button>
          </div>
        </div>
      </div>
    );
  }

  const renderTargetCard = (t: BrowserCacheTarget) => {
    const isSelected = !!selectedTargetIds[t.id];
    const displaySize = getDisplaySize(t);
    const displayFiles = getDisplayFiles(t);
    const browserLabel = shortBrowserName(t.browser_id);
    const canExpand = t.paths.length > 0 && displaySize > 0;

    return (
      <FolderCard
        key={t.id}
        itemKey={`browser_target_${t.id}`}
        title={t.name}
        description={t.description}
        tooltip={t.paths.join('\n')}
        badges={
          <>
            <span className="clean-ratio-badge">
              {browserLabel} · {t.profile_name}
            </span>
            {t.tier === 'caution' && <span className="clean-ratio-badge">Caution</span>}
            {t.tier === 'site_data' && (
              <span className="clean-ratio-badge">
                {t.can_delete ? 'Site Data' : 'Read-Only'}
              </span>
            )}
          </>
        }
        sizeText={formatBytes(displaySize)}
        subText={
          retentionDays > 0 && displaySize < t.size_bytes
            ? `of ${formatBytes(t.size_bytes)}`
            : `${displayFiles.toLocaleString()} files`
        }
        isSelected={isSelected}
        className={!t.can_delete || displaySize === 0 ? 'browser-card-readonly' : ''}
        canExpand={canExpand}
        reserveChevronSpace={true}
        isExpanded={!!expandedTargets[t.id]}
        isLoadingChildren={!!loadingTargets[t.id]}
        loadingChildrenText="Scanning browser cache items..."
        emptyChildrenText="No subfolders or items visible"
        onSelect={() => onToggleTarget(t)}
        onToggleExpand={() => void toggleExpandTarget(t)}
        childrenItems={targetChildren[t.id] || []}
        isChildSelected={() => isSelected}
        onDoubleClickChild={(child) => {
          void invoke('open_in_explorer', { path: child.path });
        }}
        rightActions={
          t.can_compress ? (
            <button
              type="button"
              className="browser-inline-lzx-btn"
              disabled={isCompressing || isPurging || isScanning || isAnyScanBusy}
              title="Compress folder in-place using Windows NTFS LZX without deleting"
              onClick={(e) => {
                e.stopPropagation();
                onCompressPaths(t.paths);
              }}
            >
              <Archive size={11} />
              <span>LZX</span>
            </button>
          ) : undefined
        }
      />
    );
  };

  const renderOriginCard = (hog: BrowserOriginHog) => {
    const isSelected = !!selectedOriginPaths[hog.path];
    return (
      <FolderCard
        key={hog.id}
        itemKey={`browser_origin_${hog.id}`}
        title={hog.origin}
        path={hog.path}
        icon={<Globe size={15} className="clean-file-icon" />}
        badges={
          <>
            <span className="clean-ratio-badge">
              {shortBrowserName(hog.browser_id)} · {hog.profile_name}
            </span>
            <span className="clean-ratio-badge">
              {hog.is_safe_cache ? 'SW Cache' : 'IndexedDB'}
            </span>
          </>
        }
        sizeText={formatBytes(hog.size_bytes)}
        subText={`${hog.file_count.toLocaleString()} files`}
        isSelected={isSelected}
        canExpand={false}
        reserveChevronSpace={false}
        onSelect={() => onToggleOrigin(hog.path)}
      />
    );
  };

  return (
    <div className="tool-view-container">
      <div className="quick-clean-results">
        {/* Topbar (Consistent with Quick Clean / Dev Cleaner / Deep Clean / Space Saver) */}
        <div className="clean-results-topbar" onWheel={handleHorizontalToolbarWheel}>
          <div className="clean-topbar-left">
            <span className="clean-total-badge">
              <Globe size={14} />
              <span>{formatBytes(activeSelectedBytes)} Selected</span>
            </span>
            <span className="clean-scan-meta">
              Found {formatBytes(result.total_safe_cache_bytes)} safe (
              {formatBytes(result.total_user_data_bytes)} total) in {result.elapsed_ms}ms
            </span>
          </div>

          <div className="clean-topbar-right">
            <div className="saver-options-group">
              <div className="saver-mode-toggle" title="Filter cache files by age">
                {[
                  { days: 0, label: 'All' },
                  { days: 7, label: '7d+' },
                  { days: 30, label: '30d+' },
                ].map((opt) => (
                  <button
                    key={opt.days}
                    type="button"
                    disabled={isScanning || isAnyScanBusy || isPurging || isCompressing}
                    className={`saver-mode-pill ${retentionDays === opt.days ? 'active' : ''}`}
                    onClick={() => onChangeRetentionDays(opt.days)}
                  >
                    {opt.label}
                  </button>
                ))}
              </div>

              <button
                type="button"
                className="clean-purge-btn"
                disabled={isPurging || isScanning || isAnyScanBusy || isCompressing || activeSelectedBytes === 0}
                onClick={() =>
                  isOriginsStage
                    ? onPurgeSelectedOrigins(activeSelectedPaths)
                    : onPurgeSelectedTargets(activeSelectedPaths)
                }
              >
                {isPurging ? (
                  <>
                    <Loader2 size={14} className="spin-icon" />
                    <span>Cleaning...</span>
                  </>
                ) : (
                  <>
                    <Trash2 size={14} />
                    <span>
                      Clean{activeSelectedCount > 0 ? ` (${activeSelectedCount})` : ''}
                    </span>
                  </>
                )}
              </button>
            </div>
          </div>
        </div>

        {/* Transparent Browser Filter + Running Lock Strip */}
        <div className="browser-status-strip" onWheel={handleHorizontalToolbarWheel}>
          <div className="browser-filter-pills">
            <button
              type="button"
              className={`browser-chip-btn ${browserFilter === 'all' ? 'active' : ''}`}
              onClick={() => {
                setBrowserFilter('all');
                setProfileFilter(null);
              }}
            >
              <span>All Browsers ({result.browsers.length})</span>
            </button>
            {result.browsers.map((b) => (
              <button
                key={b.browser_id}
                type="button"
                className={`browser-chip-btn ${browserFilter === b.browser_id ? 'active' : ''}`}
                onClick={() => {
                  setBrowserFilter(b.browser_id);
                  setProfileFilter(null);
                }}
              >
                <span>{shortBrowserName(b.browser_id)}</span>
                <span className="browser-chip-size">{formatBytes(b.total_bytes)}</span>
              </button>
            ))}
          </div>

          <div className="browser-lock-status">
            {runningBrowsers.map((b) => (
              <div key={b.browser_id} className="browser-lock-pill">
                <AlertTriangle size={12} />
                <span>
                  {shortBrowserName(b.browser_id)} ({b.running_process_count})
                </span>
                <button
                  type="button"
                  className="browser-close-outline-btn"
                  disabled={closingBrowserId !== null || isScanning || isAnyScanBusy || isPurging}
                  onClick={() => onCloseBrowser(b.browser_id)}
                  title={`Close ${b.browser_name} gracefully so locked cache files can be cleaned`}
                >
                  {closingBrowserId === b.browser_id ? (
                    <Loader2 size={11} className="spin-icon" />
                  ) : (
                    <Power size={11} />
                  )}
                  <span>Close</span>
                </button>
              </div>
            ))}
          </div>
        </div>

        {/* Transparent 5-Stage Tabs Bar */}
        <div className="browser-tabs-bar" onWheel={handleHorizontalToolbarWheel}>
          <div className="browser-stage-tabs">
            <button
              type="button"
              className={`browser-stage-pill ${activeStage === 'safe' ? 'active' : ''}`}
              onClick={() => setActiveStage('safe')}
            >
              Safe Caches ({safeTargets.length})
            </button>
            <button
              type="button"
              className={`browser-stage-pill ${activeStage === 'caution' ? 'active' : ''}`}
              onClick={() => setActiveStage('caution')}
            >
              Components &amp; AI ({cautionTargets.length})
            </button>
            <button
              type="button"
              className={`browser-stage-pill ${activeStage === 'origins' ? 'active' : ''}`}
              onClick={() => setActiveStage('origins')}
            >
              Site Origins ({filteredOrigins.length})
            </button>
            <button
              type="button"
              className={`browser-stage-pill ${activeStage === 'site_data' ? 'active' : ''}`}
              onClick={() => setActiveStage('site_data')}
            >
              Site Data ({siteDataTargets.length})
            </button>
            <button
              type="button"
              className={`browser-stage-pill ${activeStage === 'profiles' ? 'active' : ''}`}
              onClick={() => setActiveStage('profiles')}
            >
              Profiles ({allProfiles.length})
            </button>
          </div>

          <div className="browser-tab-actions">
            {profileFilter && (
              <div className="browser-profile-chip">
                <span>Profile: {profileFilter.label}</span>
                <button
                  type="button"
                  className="toolbar-filter-clear-btn"
                  onClick={() => setProfileFilter(null)}
                  title="Clear profile filter"
                >
                  <X size={12} />
                </button>
              </div>
            )}

            {((!isOriginsStage && targetMetrics.selectedCount > 0) ||
              (isOriginsStage && originMetrics.selectedCount > 0)) && (
              <button
                type="button"
                className="browser-subtle-btn"
                onClick={() =>
                  isOriginsStage
                    ? onClearOrigins()
                    : onSetTargetIds(Object.keys(selectedTargetIds), false)
                }
              >
                Clear
              </button>
            )}

            <button
              type="button"
              className="browser-subtle-btn browser-rescan-btn"
              disabled={isScanning || isAnyScanBusy || isPurging || isCompressing}
              onClick={onStartScan}
              title="Rescan browser caches"
            >
              <RefreshCw size={12} className={isScanning ? 'spin-icon' : ''} />
              <span>Rescan</span>
            </button>
          </div>
        </div>

        {/* Transparent Status / Purge Message Banner */}
        {purgeResultMsg && (() => {
          const isAlert =
            /^(failed|scan failed|no files were|no items could|cannot )/i.test(purgeResultMsg.trim()) ||
            /skipped \d+ locked|still has \d+ background/i.test(purgeResultMsg);
          return (
            <div
              className="browser-message-banner"
              style={isAlert ? { borderColor: '#f59e0b', color: '#fde68a' } : undefined}
            >
              {isAlert ? <AlertTriangle size={15} /> : <CheckCircle2 size={15} />}
              <span>{purgeResultMsg}</span>
            </div>
          );
        })()}

        {/* Transparent Scrollable Canvas Content */}
        <div className="clean-items-scroll">
          {activeStage === 'safe' &&
            (safeTargets.length === 0 ? (
              <div className="clean-empty-box">
                <CheckCircle2 size={32} />
                <span className="clean-empty-title">
                  Clean! No safe browser cache files detected for this filter.
                </span>
              </div>
            ) : (
              safeTargets.map(renderTargetCard)
            ))}

          {activeStage === 'caution' &&
            (cautionTargets.length === 0 ? (
              <div className="clean-empty-box">
                <CheckCircle2 size={32} />
                <span className="clean-empty-title">
                  No optional component archives or AI models found.
                </span>
              </div>
            ) : (
              cautionTargets.map(renderTargetCard)
            ))}

          {activeStage === 'origins' &&
            (filteredOrigins.length === 0 ? (
              <div className="clean-empty-box">
                <CheckCircle2 size={32} />
                <span className="clean-empty-title">
                  No large site storage origins (&ge; 512 KB) detected.
                </span>
              </div>
            ) : (
              filteredOrigins.map(renderOriginCard)
            ))}

          {activeStage === 'site_data' &&
            (siteDataTargets.length === 0 ? (
              <div className="clean-empty-box">
                <Database size={32} />
                <span className="clean-empty-title">
                  No IndexedDB, File System, or Extension payloads found for this filter.
                </span>
              </div>
            ) : (
              siteDataTargets.map(renderTargetCard)
            ))}

          {activeStage === 'profiles' &&
            (allProfiles.length === 0 ? (
              <div className="clean-empty-box">
                <User size={32} />
                <span className="clean-empty-title">
                  No browser profiles detected.
                </span>
              </div>
            ) : (
              allProfiles.map((prof) => (
                <FolderCard
                  key={`${prof.browser_id}_${prof.profile_dir}`}
                  itemKey={`browser_profile_${prof.browser_id}_${prof.profile_dir}`}
                  title={prof.display_name}
                  tooltip="Click to filter Safe Caches to this profile"
                  icon={<User size={15} className="clean-file-icon" />}
                  badges={
                    <>
                      <span className="clean-ratio-badge">
                        {prof.browserShortName} · {prof.profile_dir}
                      </span>
                      {prof.is_orphaned && <span className="clean-ratio-badge">Orphaned</span>}
                      {!prof.is_orphaned && prof.is_stale && (
                        <span className="clean-ratio-badge">Inactive 90d+</span>
                      )}
                    </>
                  }
                  description={`${prof.account_hint ? `${prof.account_hint} · ` : ''}${formatLastActive(
                    prof.last_active_unix
                  )} · Safe Cache: ${formatBytes(prof.safe_cache_bytes)} · Site Data: ${formatBytes(
                    prof.site_data_bytes
                  )}`}
                  sizeText={formatBytes(prof.total_bytes)}
                  subText="Inspect →"
                  canExpand={false}
                  reserveChevronSpace={false}
                  onSelect={() => {
                    setProfileFilter({
                      browserId: prof.browser_id,
                      profileDir: prof.profile_dir,
                      label: prof.display_name,
                    });
                    setActiveStage('safe');
                  }}
                />
              ))
            ))}
        </div>
      </div>
    </div>
  );
};
