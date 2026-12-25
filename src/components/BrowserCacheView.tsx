import React, { useState, useMemo } from 'react';
import {
  Globe,
  Trash2,
  Loader2,
  CheckCircle2,
  AlertTriangle,
  Folder,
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
} from '../types';
import { formatBytes } from '../utils';

interface BrowserCacheViewProps {
  result: BrowserCacheScanResult | null;
  isScanning: boolean;
  retentionDays: number;
  onChangeRetentionDays: (days: number) => void;
  onStartScan: () => void;
  selectedTargetIds: { [id: string]: boolean };
  onToggleTarget: (target: BrowserCacheTarget) => void;
  onSetTargetIds: (ids: string[], selected: boolean) => void;
  selectedOriginPaths: { [path: string]: boolean };
  onToggleOrigin: (path: string) => void;
  isPurging: boolean;
  isCompressing: boolean;
  closingBrowserId: string | null;
  purgeResultMsg: string | null;
  onPurgeSelectedTargets: (paths: string[]) => void;
  onPurgeSelectedOrigins: (paths: string[]) => void;
  onCompressPaths: (paths: string[]) => void;
  onCloseBrowser: (browserId: string) => void;
}

type BrowserCacheStage = 'safe' | 'caution' | 'origins' | 'site_data' | 'profiles';

export const BrowserCacheView: React.FC<BrowserCacheViewProps> = ({
  result,
  isScanning,
  retentionDays,
  onChangeRetentionDays,
  onStartScan,
  selectedTargetIds,
  onToggleTarget,
  onSetTargetIds,
  selectedOriginPaths,
  onToggleOrigin,
  isPurging,
  isCompressing,
  closingBrowserId,
  purgeResultMsg,
  onPurgeSelectedTargets,
  onPurgeSelectedOrigins,
  onCompressPaths,
  onCloseBrowser,
}) => {
  const [activeStage, setActiveStage] = useState<BrowserCacheStage>('safe');
  const [browserFilter, setBrowserFilter] = useState<string>('all');
  const [profileFilter, setProfileFilter] = useState<{
    browserId: string;
    profileDir: string;
    label: string;
  } | null>(null);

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
            <button
              type="button"
              className="canvas-hero-btn-filled"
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

    return (
      <div
        key={t.id}
        className={`clean-item-card ${isSelected ? 'selected-row' : ''} ${
          !t.can_delete || displaySize === 0 ? 'browser-card-readonly' : ''
        }`}
        title={t.paths.join('\n')}
        onClick={() => onToggleTarget(t)}
      >
        <div className="clean-item-left">
          <Folder size={15} className="folder-icon" />
          <div className="clean-item-info">
            <div className="clean-item-title-row">
              <span className="clean-item-name">{t.name}</span>
              <span className="clean-ratio-badge">
                {browserLabel} · {t.profile_name}
              </span>
              {t.tier === 'caution' && (
                <span className="clean-ratio-badge">Caution</span>
              )}
              {t.tier === 'site_data' && (
                <span className="clean-ratio-badge">
                  {t.can_delete ? 'Site Data' : 'Read-Only'}
                </span>
              )}
            </div>
            <span className="clean-item-desc">{t.description}</span>
          </div>
        </div>

        <div className="clean-item-right">
          {t.can_compress && (
            <button
              type="button"
              className="browser-inline-lzx-btn"
              disabled={isCompressing}
              title="Compress folder in-place using Windows NTFS LZX without deleting"
              onClick={(e) => {
                e.stopPropagation();
                onCompressPaths(t.paths);
              }}
            >
              <Archive size={11} />
              <span>LZX</span>
            </button>
          )}
          <span className="clean-item-size">{formatBytes(displaySize)}</span>
          <span className="clean-item-files">
            {retentionDays > 0 && displaySize < t.size_bytes
              ? `of ${formatBytes(t.size_bytes)}`
              : `${displayFiles.toLocaleString()} files`}
          </span>
        </div>
      </div>
    );
  };

  const renderOriginCard = (hog: BrowserOriginHog) => {
    const isSelected = !!selectedOriginPaths[hog.path];
    return (
      <div
        key={hog.id}
        className={`clean-item-card ${isSelected ? 'selected-row' : ''}`}
        title={hog.path}
        onClick={() => onToggleOrigin(hog.path)}
      >
        <div className="clean-item-left">
          <Globe size={15} className="clean-file-icon" />
          <div className="clean-item-info">
            <div className="clean-item-title-row">
              <span className="clean-item-name">{hog.origin}</span>
              <span className="clean-ratio-badge">
                {shortBrowserName(hog.browser_id)} · {hog.profile_name}
              </span>
              <span className="clean-ratio-badge">
                {hog.is_safe_cache ? 'SW Cache' : 'IndexedDB'}
              </span>
            </div>
            <span className="clean-item-path">{hog.path}</span>
          </div>
        </div>
        <div className="clean-item-right">
          <span className="clean-item-size">{formatBytes(hog.size_bytes)}</span>
          <span className="clean-item-files">{hog.file_count.toLocaleString()} files</span>
        </div>
      </div>
    );
  };

  return (
    <div className="tool-view-container">
      <div className="quick-clean-results">
        {/* Topbar (Consistent with Quick Clean / Dev Cleaner / Deep Clean / Space Saver) */}
        <div className="clean-results-topbar">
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
                    disabled={isScanning || isPurging}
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
                disabled={isPurging || isScanning || activeSelectedBytes === 0}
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
        <div className="browser-status-strip">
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
                  disabled={closingBrowserId === b.browser_id}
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
        <div className="browser-tabs-bar">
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

            {!isOriginsStage && targetMetrics.selectedCount > 0 && (
              <button
                type="button"
                className="browser-subtle-btn"
                onClick={() => onSetTargetIds(Object.keys(selectedTargetIds), false)}
              >
                Clear
              </button>
            )}

            <button
              type="button"
              className="browser-subtle-btn browser-rescan-btn"
              disabled={isScanning}
              onClick={onStartScan}
              title="Rescan browser caches"
            >
              <RefreshCw size={12} className={isScanning ? 'spin-icon' : ''} />
              <span>Rescan</span>
            </button>
          </div>
        </div>

        {/* Transparent Status / Purge Message Banner */}
        {purgeResultMsg && (
          <div className="browser-message-banner">
            <CheckCircle2 size={15} />
            <span>{purgeResultMsg}</span>
          </div>
        )}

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
                <div
                  key={`${prof.browser_id}_${prof.profile_dir}`}
                  className="clean-item-card"
                  title="Click to filter Safe Caches to this profile"
                  onClick={() => {
                    setProfileFilter({
                      browserId: prof.browser_id,
                      profileDir: prof.profile_dir,
                      label: prof.display_name,
                    });
                    setActiveStage('safe');
                  }}
                >
                  <div className="clean-item-left">
                    <User size={15} className="clean-file-icon" />
                    <div className="clean-item-info">
                      <div className="clean-item-title-row">
                        <span className="clean-item-name">{prof.display_name}</span>
                        <span className="clean-ratio-badge">
                          {prof.browserShortName} · {prof.profile_dir}
                        </span>
                        {prof.is_orphaned && (
                          <span className="clean-ratio-badge">Orphaned</span>
                        )}
                        {!prof.is_orphaned && prof.is_stale && (
                          <span className="clean-ratio-badge">Inactive 90d+</span>
                        )}
                      </div>
                      <span className="clean-item-desc">
                        {prof.account_hint ? `${prof.account_hint} · ` : ''}
                        {formatLastActive(prof.last_active_unix)} · Safe Cache:{' '}
                        {formatBytes(prof.safe_cache_bytes)} · Site Data:{' '}
                        {formatBytes(prof.site_data_bytes)}
                      </span>
                    </div>
                  </div>
                  <div className="clean-item-right">
                    <span className="clean-item-size">{formatBytes(prof.total_bytes)}</span>
                    <span className="clean-item-files">Inspect &rarr;</span>
                  </div>
                </div>
              ))
            ))}
        </div>
      </div>
    </div>
  );
};
