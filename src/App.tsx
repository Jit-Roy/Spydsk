import React, { useState, useEffect, useCallback, useRef } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import {
  Sparkles,
  Terminal,
  Copy,
  Trash2,
  Archive,
  CheckCircle2,
  Loader2,
  AlertTriangle,
  ChevronRight,
  ChevronDown,
  Folder,
  File,
  RefreshCw,
} from 'lucide-react';
import { TitleBar } from './components/TitleBar';
import { StorageSidebar } from './components/StorageSidebar';
import { RightSidebar } from './components/RightSidebar';
import { MainContentView } from './components/MainContentView';
import { SettingsView } from './components/SettingsView';
import { BrowserCacheView } from './components/BrowserCacheView';
import { FolderCard } from './components/FolderCard';
import {
  DriveInfo,
  ScanProgress,
  ScanSummary,
  AppMode,
  CategoryFilterType,
  QuickCleanResult,
  DevCleanResult,
  DuplicateFinderResult,
  CategoryChildItem,
  SpaceSaverResult,
  SpaceSaverCompressOptions,
  SpaceSaverCompressResult,
  BrowserCacheScanResult,
  BrowserCacheTarget,
  BrowserCachePurgeResult,
  BrowserProcessActionResult,
  AppSettings,
  DEFAULT_SETTINGS,
} from './types';
import {
  formatBytes,
  setGlobalUnitFormat,
  handleHorizontalToolbarWheel,
  isEditableEventTarget,
  isPathProtectedByRules,
  handleKeyboardActivate,
} from './utils';
import './App.css';

export const App: React.FC = () => {
  const [drives, setDrives] = useState<DriveInfo[]>([]);
  const [selectedPath, setSelectedPath] = useState<string>('C:\\');
  const [isScanning, setIsScanning] = useState<boolean>(false);
  const [scanningScope, setScanningScope] = useState<{
    mode: AppMode;
    driveKey: string;
  } | null>(null);
  const scanningScopeRef = useRef<{ mode: AppMode; driveKey: string } | null>(null);
  scanningScopeRef.current = scanningScope;
  const isScanningRef = useRef<boolean>(false);
  isScanningRef.current = isScanning;
  const browserScanSeqRef = useRef<number>(0);
  const [driveSyncKey, setDriveSyncKey] = useState<string>('C:\\');
  const [progress, setProgress] = useState<ScanProgress | null>(null);
  const [summary, setSummary] = useState<ScanSummary | null>(null);
  const [explorerErrorMsg, setExplorerErrorMsg] = useState<string | null>(null);
  const [selectedCategory, setSelectedCategory] = useState<CategoryFilterType>('All');
  const [activeMode, setActiveMode] = useState<AppMode>('explorer');
  const [activeView, setActiveView] = useState<'tree' | 'file'>('tree');

  // Quick Clean state
  const [quickCleanResult, setQuickCleanResult] = useState<QuickCleanResult | null>(null);
  const [selectedCleanCategories, setSelectedCleanCategories] = useState<{ [id: string]: boolean }>({});
  const [isPurging, setIsPurging] = useState<boolean>(false);
  const [purgeSuccessMsg, setPurgeSuccessMsg] = useState<string | null>(null);

  // Deep Clean state
  const [deepCleanResult, setDeepCleanResult] = useState<QuickCleanResult | null>(null);
  const [selectedDeepCleanCategories, setSelectedDeepCleanCategories] = useState<{ [id: string]: boolean }>({});
  const [isDeepPurging, setIsDeepPurging] = useState<boolean>(false);
  const [deepPurgeSuccessMsg, setDeepPurgeSuccessMsg] = useState<string | null>(null);

  // Dev Cleaner state
  const [devCleanResult, setDevCleanResult] = useState<DevCleanResult | null>(null);
  const [selectedDevItems, setSelectedDevItems] = useState<{ [path: string]: boolean }>({});
  const [isDevPurging, setIsDevPurging] = useState<boolean>(false);
  const [devPurgeSuccessMsg, setDevPurgeSuccessMsg] = useState<string | null>(null);

  // Duplicate Finder state
  const [duplicateResult, setDuplicateResult] = useState<DuplicateFinderResult | null>(null);
  const [selectedDuplicateFiles, setSelectedDuplicateFiles] = useState<{ [path: string]: boolean }>({});
  const [isDupPurging, setIsDupPurging] = useState<boolean>(false);
  const [dupPurgeSuccessMsg, setDupPurgeSuccessMsg] = useState<string | null>(null);
  const [collapsedDupGroups, setCollapsedDupGroups] = useState<{ [groupId: string]: boolean }>({});

  // Space Saver & Compression state
  const [spaceSaverResult, setSpaceSaverResult] = useState<SpaceSaverResult | null>(null);
  const [selectedSpaceSaverItems, setSelectedSpaceSaverItems] = useState<{ [id: string]: boolean }>({});
  const [spaceSaverMode, setSpaceSaverMode] = useState<'zip' | 'compact'>('zip');
  const [spaceSaverRemoveOriginal, setSpaceSaverRemoveOriginal] = useState<boolean>(true);
  const [isCompressing, setIsCompressing] = useState<boolean>(false);
  const [compressSuccessMsg, setCompressSuccessMsg] = useState<string | null>(null);

  // Browser Cache Manager state
  const [browserCacheResult, setBrowserCacheResult] = useState<BrowserCacheScanResult | null>(null);
  const [browserRetentionDays, setBrowserRetentionDays] = useState<number>(0);
  const [selectedBrowserTargets, setSelectedBrowserTargets] = useState<{ [id: string]: boolean }>({});
  const [selectedBrowserOrigins, setSelectedBrowserOrigins] = useState<{ [path: string]: boolean }>({});
  const [isBrowserPurging, setIsBrowserPurging] = useState<boolean>(false);
  const [isBrowserCompressing, setIsBrowserCompressing] = useState<boolean>(false);
  const [closingBrowserId, setClosingBrowserId] = useState<string | null>(null);
  const [browserPurgeMsg, setBrowserPurgeMsg] = useState<string | null>(null);

  // Granular Category Child & Expansion state across cleaning views
  const [expandedCategories, setExpandedCategories] = useState<{ [id: string]: boolean }>({});
  const [categoryChildren, setCategoryChildren] = useState<{ [id: string]: CategoryChildItem[] }>({});
  const [loadingChildren, setLoadingChildren] = useState<{ [id: string]: boolean }>({});
  const [selectedChildPaths, setSelectedChildPaths] = useState<{ [path: string]: boolean }>({});
  const [excludedChildPaths, setExcludedChildPaths] = useState<{ [path: string]: boolean }>({});

  // Per-drive cached scan/cleaner UI snapshots so switching drives preserves previous data
  interface DriveUiSnapshot {
    summary: ScanSummary | null;
    explorerErrorMsg: string | null;
    selectedCategory: CategoryFilterType;
    quickCleanResult: QuickCleanResult | null;
    selectedCleanCategories: { [id: string]: boolean };
    purgeSuccessMsg: string | null;
    deepCleanResult: QuickCleanResult | null;
    selectedDeepCleanCategories: { [id: string]: boolean };
    deepPurgeSuccessMsg: string | null;
    devCleanResult: DevCleanResult | null;
    selectedDevItems: { [path: string]: boolean };
    devPurgeSuccessMsg: string | null;
    duplicateResult: DuplicateFinderResult | null;
    selectedDuplicateFiles: { [path: string]: boolean };
    dupPurgeSuccessMsg: string | null;
    collapsedDupGroups: { [groupId: string]: boolean };
    spaceSaverResult: SpaceSaverResult | null;
    selectedSpaceSaverItems: { [id: string]: boolean };
    compressSuccessMsg: string | null;
    expandedCategories: { [id: string]: boolean };
    categoryChildren: { [id: string]: CategoryChildItem[] };
    selectedChildPaths: { [path: string]: boolean };
    excludedChildPaths: { [path: string]: boolean };
  }

  const normalizeDriveKey = (drivePath: string) => {
    const trimmed = drivePath.trim().replace(/\//g, '\\').replace(/\\+$/, '').toLowerCase();
    return trimmed.length === 2 && trimmed.endsWith(':') ? `${trimmed}\\` : trimmed;
  };

  const driveCacheRef = useRef<{ [key: string]: DriveUiSnapshot }>({});
  const selectedPathRef = useRef<string>(selectedPath);
  selectedPathRef.current = selectedPath;
  const committedDriveKeyRef = useRef<string>('c:\\');
  const driveSwitchSeqRef = useRef<number>(0);
  const modeScanSeqRef = useRef<{ [mode: string]: number }>({});

  const createEmptyDriveSnapshot = (): DriveUiSnapshot => ({
    summary: null,
    explorerErrorMsg: null,
    selectedCategory: 'All',
    quickCleanResult: null,
    selectedCleanCategories: {},
    purgeSuccessMsg: null,
    deepCleanResult: null,
    selectedDeepCleanCategories: {},
    deepPurgeSuccessMsg: null,
    devCleanResult: null,
    selectedDevItems: {},
    devPurgeSuccessMsg: null,
    duplicateResult: null,
    selectedDuplicateFiles: {},
    dupPurgeSuccessMsg: null,
    collapsedDupGroups: {},
    spaceSaverResult: null,
    selectedSpaceSaverItems: {},
    compressSuccessMsg: null,
    expandedCategories: {},
    categoryChildren: {},
    selectedChildPaths: {},
    excludedChildPaths: {},
  });

  const commitDrivePatch = (
    driveKey: string,
    patch: Partial<DriveUiSnapshot>,
    applyActive: () => void
  ) => {
    const existing = driveCacheRef.current[driveKey] || createEmptyDriveSnapshot();
    driveCacheRef.current[driveKey] = {
      ...existing,
      ...patch,
    };
    if (normalizeDriveKey(selectedPathRef.current) === driveKey) {
      applyActive();
    }
  };

  // User Settings state with localStorage persistence
  const [settings, setSettings] = useState<AppSettings>(() => {
    try {
      const saved = localStorage.getItem('spydsk_settings');
      if (saved) {
        const parsed = JSON.parse(saved);
        const merged = { ...DEFAULT_SETTINGS, ...parsed };
        setGlobalUnitFormat(merged.scanUnitFormat);
        return merged;
      }
    } catch (e) {
      console.warn('Failed to parse settings from localStorage', e);
    }
    setGlobalUnitFormat(DEFAULT_SETTINGS.scanUnitFormat);
    return DEFAULT_SETTINGS;
  });

  const handleUpdateSettings = (newSettings: Partial<AppSettings>) => {
    setSettings((prev) => {
      const updated = { ...prev, ...newSettings };
      try {
        localStorage.setItem('spydsk_settings', JSON.stringify(updated));
      } catch (e) {
        console.warn('Failed to persist settings', e);
      }
      if (newSettings.scanUnitFormat) {
        setGlobalUnitFormat(newSettings.scanUnitFormat);
      }
      return updated;
    });
  };

  const handleResetSettings = () => {
    setSettings(DEFAULT_SETTINGS);
    try {
      localStorage.setItem('spydsk_settings', JSON.stringify(DEFAULT_SETTINGS));
    } catch (e) {
      console.warn('Failed to persist settings', e);
    }
    setGlobalUnitFormat(DEFAULT_SETTINGS.scanUnitFormat);
  };

  const isPathProtected = useCallback(
    (path: string): boolean => isPathProtectedByRules(path, undefined, settings.protectedPaths),
    [settings.protectedPaths]
  );

  const keyBelongsToMode = (key: string, mode: AppMode): boolean => {
    if (mode === 'deep_clean') return key.startsWith('deep_');
    if (mode === 'space_saver') return key.startsWith('space_');
    if (mode === 'dev_clean') {
      return !key.startsWith('space_') && !key.startsWith('deep_') && (key.includes(':') || key.includes('\\'));
    }
    if (mode === 'quick_clean') {
      return !key.startsWith('deep_') && !key.startsWith('space_') && !key.includes(':') && !key.includes('\\');
    }
    return false;
  };

  const omitModeEntries = <T,>(map: { [k: string]: T }, mode: AppMode): { [k: string]: T } => {
    const next: { [k: string]: T } = {};
    for (const k of Object.keys(map)) {
      if (!keyBelongsToMode(k, mode)) {
        next[k] = map[k];
      }
    }
    return next;
  };

  const childSelKey = (mode: AppMode, itemPath: string): string => `${mode}::${itemPath}`;

  const omitChildModeEntries = (
    map: { [k: string]: boolean },
    mode: AppMode
  ): { [k: string]: boolean } => {
    const prefix = `${mode}::`;
    const next: { [k: string]: boolean } = {};
    for (const k of Object.keys(map)) {
      if (!k.startsWith(prefix)) {
        next[k] = map[k];
      }
    }
    return next;
  };

  const clearChildStateForMode = useCallback((mode: AppMode) => {
    if (!['quick_clean', 'deep_clean', 'dev_clean', 'space_saver'].includes(mode)) return;
    setExpandedCategories((prev) => omitModeEntries(prev, mode));
    setCategoryChildren((prev) => omitModeEntries(prev, mode));
    setLoadingChildren((prev) => omitModeEntries(prev, mode));
    setSelectedChildPaths((prev) => omitChildModeEntries(prev, mode));
    setExcludedChildPaths((prev) => omitChildModeEntries(prev, mode));
  }, []);

  const runBrowserCacheScan = useCallback(async (retentionDays: number): Promise<boolean> => {
    if (isScanningRef.current) return false;
    const seq = ++browserScanSeqRef.current;
    isScanningRef.current = true;
    setIsScanning(true);
    setScanningScope({
      mode: 'browser_cache',
      driveKey: normalizeDriveKey(selectedPathRef.current),
    });
    try {
      const result: BrowserCacheScanResult = await invoke('browser_cache_scan', {
        retentionDays,
        protectedPaths: settings.protectedPaths,
      });
      if (seq !== browserScanSeqRef.current) return false;
      setBrowserRetentionDays(result.retention_days);
      setBrowserCacheResult(result);
      setSelectedBrowserTargets({});
      setSelectedBrowserOrigins({});
      return true;
    } catch (err) {
      console.error('Browser cache scan error:', err);
      if (seq === browserScanSeqRef.current) {
        setBrowserPurgeMsg('Failed to scan browser caches.');
      }
      return false;
    } finally {
      if (seq === browserScanSeqRef.current) {
        isScanningRef.current = false;
        setIsScanning(false);
        setScanningScope(null);
      }
    }
  }, [settings.protectedPaths]);

  // Mode-Aware Scanning Trigger
  const handleStartScan = useCallback(async (target?: string | React.MouseEvent) => {
    if (isScanningRef.current) return;

    const scanPath = typeof target === 'string' ? target : selectedPath;
    const scanKey = normalizeDriveKey(scanPath);

    modeScanSeqRef.current[activeMode] = (modeScanSeqRef.current[activeMode] || 0) + 1;
    // Reset only the active mode's granular child expansion and selections
    clearChildStateForMode(activeMode);

    if (activeMode === 'browser_cache') {
      setBrowserPurgeMsg(null);
      await runBrowserCacheScan(browserRetentionDays);
      return;
    }

    isScanningRef.current = true;
    setIsScanning(true);
    setScanningScope({ mode: activeMode, driveKey: scanKey });

    if (activeMode === 'explorer') {
      setProgress(null);
      setSummary(null);
      setExplorerErrorMsg(null);
      setSelectedCategory('All');

      try {
        const result: ScanSummary = await invoke('start_scan', {
          path: scanPath,
          options: {
            skip_junctions: settings.skipJunctions,
            min_file_size_bytes: (settings.minFileSizeKb || 0) * 1024,
            protected_paths: settings.protectedPaths,
          },
        });
        commitDrivePatch(scanKey, { summary: result, explorerErrorMsg: null, selectedCategory: 'All' }, () => {
          setSummary(result);
          setExplorerErrorMsg(null);
          setSelectedCategory('All');
        });
      } catch (err) {
        console.error('Scan error:', err);
        const errMsg = `Scan failed: ${String(err)}`;
        commitDrivePatch(scanKey, { summary: null, explorerErrorMsg: errMsg }, () => {
          setSummary(null);
          setExplorerErrorMsg(errMsg);
        });
      } finally {
        isScanningRef.current = false;
        setIsScanning(false);
        setScanningScope(null);
      }
    } else if (activeMode === 'quick_clean') {
      setPurgeSuccessMsg(null);
      try {
        const result: QuickCleanResult = await invoke('quick_clean_scan', {
          drive: scanPath,
          protectedPaths: settings.protectedPaths,
        });
        const snap = driveCacheRef.current[scanKey] || createEmptyDriveSnapshot();
        commitDrivePatch(
          scanKey,
          {
            quickCleanResult: result,
            selectedCleanCategories: {},
            purgeSuccessMsg: null,
            expandedCategories: omitModeEntries(snap.expandedCategories, 'quick_clean'),
            categoryChildren: omitModeEntries(snap.categoryChildren, 'quick_clean'),
            selectedChildPaths: omitChildModeEntries(snap.selectedChildPaths, 'quick_clean'),
            excludedChildPaths: omitChildModeEntries(snap.excludedChildPaths, 'quick_clean'),
          },
          () => {
            setQuickCleanResult(result);
            setSelectedCleanCategories({});
            clearChildStateForMode('quick_clean');
          }
        );
      } catch (err) {
        console.error('Quick clean scan error:', err);
        commitDrivePatch(scanKey, { purgeSuccessMsg: `Scan failed: ${String(err)}` }, () => {
          setPurgeSuccessMsg(`Scan failed: ${String(err)}`);
        });
      } finally {
        isScanningRef.current = false;
        setIsScanning(false);
        setScanningScope(null);
      }
    } else if (activeMode === 'deep_clean') {
      setDeepPurgeSuccessMsg(null);
      try {
        const result: QuickCleanResult = await invoke('deep_clean_scan', {
          drive: scanPath,
          protectedPaths: settings.protectedPaths,
        });
        const snap = driveCacheRef.current[scanKey] || createEmptyDriveSnapshot();
        commitDrivePatch(
          scanKey,
          {
            deepCleanResult: result,
            selectedDeepCleanCategories: {},
            deepPurgeSuccessMsg: null,
            expandedCategories: omitModeEntries(snap.expandedCategories, 'deep_clean'),
            categoryChildren: omitModeEntries(snap.categoryChildren, 'deep_clean'),
            selectedChildPaths: omitChildModeEntries(snap.selectedChildPaths, 'deep_clean'),
            excludedChildPaths: omitChildModeEntries(snap.excludedChildPaths, 'deep_clean'),
          },
          () => {
            setDeepCleanResult(result);
            setSelectedDeepCleanCategories({});
            clearChildStateForMode('deep_clean');
          }
        );
      } catch (err) {
        console.error('Deep clean scan error:', err);
        commitDrivePatch(scanKey, { deepPurgeSuccessMsg: `Scan failed: ${String(err)}` }, () => {
          setDeepPurgeSuccessMsg(`Scan failed: ${String(err)}`);
        });
      } finally {
        isScanningRef.current = false;
        setIsScanning(false);
        setScanningScope(null);
      }
    } else if (activeMode === 'dev_clean') {
      setDevPurgeSuccessMsg(null);
      try {
        const result: DevCleanResult = await invoke('dev_clean_scan', {
          drive: scanPath,
          protectedPaths: settings.protectedPaths,
        });
        const snap = driveCacheRef.current[scanKey] || createEmptyDriveSnapshot();
        commitDrivePatch(
          scanKey,
          {
            devCleanResult: result,
            selectedDevItems: {},
            devPurgeSuccessMsg: null,
            expandedCategories: omitModeEntries(snap.expandedCategories, 'dev_clean'),
            categoryChildren: omitModeEntries(snap.categoryChildren, 'dev_clean'),
            selectedChildPaths: omitChildModeEntries(snap.selectedChildPaths, 'dev_clean'),
            excludedChildPaths: omitChildModeEntries(snap.excludedChildPaths, 'dev_clean'),
          },
          () => {
            setDevCleanResult(result);
            setSelectedDevItems({});
            clearChildStateForMode('dev_clean');
          }
        );
      } catch (err) {
        console.error('Dev clean scan error:', err);
        commitDrivePatch(scanKey, { devPurgeSuccessMsg: `Scan failed: ${String(err)}` }, () => {
          setDevPurgeSuccessMsg(`Scan failed: ${String(err)}`);
        });
      } finally {
        isScanningRef.current = false;
        setIsScanning(false);
        setScanningScope(null);
      }
    } else if (activeMode === 'duplicates') {
      setDupPurgeSuccessMsg(null);
      try {
        const result: DuplicateFinderResult = await invoke('duplicate_scan', {
          drive: scanPath,
          protectedPaths: settings.protectedPaths,
        });
        commitDrivePatch(
          scanKey,
          { duplicateResult: result, selectedDuplicateFiles: {}, dupPurgeSuccessMsg: null },
          () => {
            setDuplicateResult(result);
            setSelectedDuplicateFiles({});
          }
        );
      } catch (err) {
        console.error('Duplicate scan error:', err);
        commitDrivePatch(scanKey, { dupPurgeSuccessMsg: `Scan failed: ${String(err)}` }, () => {
          setDupPurgeSuccessMsg(`Scan failed: ${String(err)}`);
        });
      } finally {
        isScanningRef.current = false;
        setIsScanning(false);
        setScanningScope(null);
      }
    } else if (activeMode === 'space_saver') {
      setCompressSuccessMsg(null);
      try {
        const result: SpaceSaverResult = await invoke('space_saver_scan', {
          drive: scanPath,
          protectedPaths: settings.protectedPaths,
        });
        const snap = driveCacheRef.current[scanKey] || createEmptyDriveSnapshot();
        commitDrivePatch(
          scanKey,
          {
            spaceSaverResult: result,
            selectedSpaceSaverItems: {},
            compressSuccessMsg: null,
            expandedCategories: omitModeEntries(snap.expandedCategories, 'space_saver'),
            categoryChildren: omitModeEntries(snap.categoryChildren, 'space_saver'),
          },
          () => {
            setSpaceSaverResult(result);
            setSelectedSpaceSaverItems({});
            clearChildStateForMode('space_saver');
          }
        );
      } catch (err) {
        console.error('Space saver scan error:', err);
        commitDrivePatch(scanKey, { compressSuccessMsg: `Scan failed: ${String(err)}` }, () => {
          setCompressSuccessMsg(`Scan failed: ${String(err)}`);
        });
      } finally {
        isScanningRef.current = false;
        setIsScanning(false);
        setScanningScope(null);
      }
    } else {
      isScanningRef.current = false;
      setIsScanning(false);
      setScanningScope(null);
    }
  }, [
    selectedPath,
    activeMode,
    settings.skipJunctions,
    settings.minFileSizeKb,
    settings.protectedPaths,
    browserRetentionDays,
    runBrowserCacheScan,
    clearChildStateForMode,
  ]);

  const applyDriveSnapshotToState = useCallback(
    (driveKey: string, cached: DriveUiSnapshot | undefined, backendSummary: ScanSummary | null) => {
      committedDriveKeyRef.current = driveKey;
      if (cached) {
        setSummary(cached.summary ?? backendSummary);
        setExplorerErrorMsg(cached.explorerErrorMsg ?? null);
        setSelectedCategory(cached.selectedCategory);
        setQuickCleanResult(cached.quickCleanResult);
        setSelectedCleanCategories(cached.selectedCleanCategories);
        setPurgeSuccessMsg(cached.purgeSuccessMsg);
        setDeepCleanResult(cached.deepCleanResult);
        setSelectedDeepCleanCategories(cached.selectedDeepCleanCategories);
        setDeepPurgeSuccessMsg(cached.deepPurgeSuccessMsg);
        setDevCleanResult(cached.devCleanResult);
        setSelectedDevItems(cached.selectedDevItems);
        setDevPurgeSuccessMsg(cached.devPurgeSuccessMsg);
        setDuplicateResult(cached.duplicateResult);
        setSelectedDuplicateFiles(cached.selectedDuplicateFiles);
        setDupPurgeSuccessMsg(cached.dupPurgeSuccessMsg);
        setCollapsedDupGroups(cached.collapsedDupGroups);
        setSpaceSaverResult(cached.spaceSaverResult);
        setSelectedSpaceSaverItems(cached.selectedSpaceSaverItems);
        setCompressSuccessMsg(cached.compressSuccessMsg);
        setExpandedCategories(cached.expandedCategories);
        setCategoryChildren(cached.categoryChildren);
        setSelectedChildPaths(cached.selectedChildPaths);
        setExcludedChildPaths(cached.excludedChildPaths);
      } else {
        setSummary(backendSummary);
        setExplorerErrorMsg(null);
        setSelectedCategory('All');
        setQuickCleanResult(null);
        setSelectedCleanCategories({});
        setPurgeSuccessMsg(null);
        setDeepCleanResult(null);
        setSelectedDeepCleanCategories({});
        setDeepPurgeSuccessMsg(null);
        setDevCleanResult(null);
        setSelectedDevItems({});
        setDevPurgeSuccessMsg(null);
        setDuplicateResult(null);
        setSelectedDuplicateFiles({});
        setDupPurgeSuccessMsg(null);
        setCollapsedDupGroups({});
        setSpaceSaverResult(null);
        setSelectedSpaceSaverItems({});
        setCompressSuccessMsg(null);
        setExpandedCategories({});
        setCategoryChildren({});
        setSelectedChildPaths({});
        setExcludedChildPaths({});
      }
    },
    []
  );

  const refreshDrives = useCallback(async () => {
    try {
      const detectedDrives: DriveInfo[] = await invoke('get_drives');
      setDrives(detectedDrives);
      if (
        detectedDrives.length > 0 &&
        !detectedDrives.some(
          (d) => normalizeDriveKey(d.mount_point) === normalizeDriveKey(selectedPathRef.current)
        )
      ) {
        const prevKey = committedDriveKeyRef.current;
        if (prevKey) {
          delete driveCacheRef.current[prevKey];
        }
        const fallback = detectedDrives[0].mount_point;
        const fallbackKey = normalizeDriveKey(fallback);
        const seq = ++driveSwitchSeqRef.current;
        setSelectedPath(fallback);
        selectedPathRef.current = fallback;
        setProgress(null);
        setLoadingChildren({});
        const backendSummary = await invoke<ScanSummary | null>('switch_active_drive', {
          drive: fallback,
        }).catch(() => null);
        if (seq === driveSwitchSeqRef.current) {
          applyDriveSnapshotToState(fallbackKey, driveCacheRef.current[fallbackKey], backendSummary);
          setDriveSyncKey(fallback);
        }
      }
    } catch (err) {
      console.error('Failed to refresh drives', err);
    }
  }, [applyDriveSnapshotToState]);

  // Load drives on mount (runs strictly once)
  useEffect(() => {
    // Reveal the initially-hidden window right after React commits the first dark frame.
    const revealTimer = window.setTimeout(() => {
      invoke('reveal_main_window').catch(() => {});
    }, 16);

    const initApp = async () => {
      try {
        const detectedDrives: DriveInfo[] = await invoke('get_drives');
        setDrives(detectedDrives);

        if (detectedDrives.length > 0) {
          const initialDrive = detectedDrives[0].mount_point;
          committedDriveKeyRef.current = normalizeDriveKey(initialDrive);
          setSelectedPath(initialDrive);
          selectedPathRef.current = initialDrive;
          await invoke('switch_active_drive', { drive: initialDrive }).catch(() => {});
          setDriveSyncKey(initialDrive);
        }
      } catch (err) {
        console.error('Failed to init drives', err);
      }
    };

    initApp();

    const unlistenProgress = listen<ScanProgress>('scan-progress', (event) => {
      const scope = scanningScopeRef.current;
      if (scope && scope.mode === 'explorer' && scope.driveKey !== normalizeDriveKey(selectedPathRef.current)) {
        return;
      }
      setProgress(event.payload);
    });

    const unlistenDrives = listen('drives-updated', () => {
      refreshDrives();
    });

    const unlistenTreeUpdated = listen<{
      drive_key: string;
      summary: ScanSummary;
    }>('scan-tree-updated', (event) => {
      const { drive_key, summary: nextSummary } = event.payload;
      if (driveCacheRef.current[drive_key]) {
        driveCacheRef.current[drive_key] = {
          ...driveCacheRef.current[drive_key],
          summary: nextSummary,
        };
      }
      if (normalizeDriveKey(selectedPathRef.current) === drive_key) {
        setSummary(nextSummary);
      }
      refreshDrives();
    });

    return () => {
      window.clearTimeout(revealTimer);
      unlistenProgress.then((unlisten) => unlisten());
      unlistenDrives.then((unlisten) => unlisten());
      unlistenTreeUpdated.then((unlisten) => unlisten());
    };
  }, [refreshDrives]);

  // Expand/collapse category to view child files/subfolders
  const toggleExpandCategory = async (
    mode: AppMode,
    key: string,
    path: string,
    deepCategoryId?: string,
    paths?: string[]
  ) => {
    const originDrive = selectedPath;
    const originKey = normalizeDriveKey(originDrive);
    const scanSeqAtStart = modeScanSeqRef.current[mode] || 0;
    const nextState = !expandedCategories[key];
    setExpandedCategories((prev) => ({ ...prev, [key]: nextState }));
    if (nextState && !categoryChildren[key] && (path || (paths && paths.length > 0) || deepCategoryId)) {
      setLoadingChildren((prev) => ({ ...prev, [key]: true }));
      try {
        const children: CategoryChildItem[] = deepCategoryId
          ? await invoke('list_deep_clean_children', {
              drive: originDrive,
              categoryId: deepCategoryId,
            })
          : key === 'browser_cache'
            ? await invoke('list_quick_clean_browser_cache_children', {
                protectedPaths: settings.protectedPaths,
              })
            : await invoke('list_category_children', {
                path,
                paths: paths && paths.length > 0 ? paths : undefined,
                protectedPaths: settings.protectedPaths,
              });
        if (
          normalizeDriveKey(selectedPathRef.current) !== originKey ||
          (modeScanSeqRef.current[mode] || 0) !== scanSeqAtStart
        ) {
          return;
        }
        setCategoryChildren((prev) => ({ ...prev, [key]: children }));
      } catch (err) {
        console.error('Failed to list children for', path, err);
        if (
          normalizeDriveKey(selectedPathRef.current) === originKey &&
          (modeScanSeqRef.current[mode] || 0) === scanSeqAtStart
        ) {
          setCategoryChildren((prev) => ({ ...prev, [key]: [] }));
        }
      } finally {
        if (normalizeDriveKey(selectedPathRef.current) === originKey) {
          setLoadingChildren((prev) => ({ ...prev, [key]: false }));
        }
      }
    }
  };

  // Shared parent/child selection helpers across Quick Clean, Deep Clean, and Dev Cleaner
  const toggleCategoryWithChildren = (
    mode: AppMode,
    selectionMap: { [key: string]: boolean },
    setSelectionMap: React.Dispatch<React.SetStateAction<{ [key: string]: boolean }>>,
    selectKey: string,
    childrenKey: string,
    sizeBytes: number
  ) => {
    if (sizeBytes === 0) return;
    const isCurrentlySelected = !!selectionMap[selectKey];
    setSelectionMap((prev) => ({ ...prev, [selectKey]: !isCurrentlySelected }));

    const children = categoryChildren[childrenKey] || [];
    if (children.length > 0) {
      setExcludedChildPaths((prev) => {
        const next = { ...prev };
        children.forEach((c) => delete next[childSelKey(mode, c.path)]);
        return next;
      });
      setSelectedChildPaths((prev) => {
        const next = { ...prev };
        children.forEach((c) => delete next[childSelKey(mode, c.path)]);
        return next;
      });
    }
  };

  const toggleChildSelection = (mode: AppMode, isParentSelected: boolean, child: CategoryChildItem) => {
    if (isPathProtected(child.path)) return;
    const key = childSelKey(mode, child.path);
    if (isParentSelected) {
      setExcludedChildPaths((prev) => ({
        ...prev,
        [key]: !prev[key],
      }));
    } else {
      setSelectedChildPaths((prev) => ({
        ...prev,
        [key]: !prev[key],
      }));
    }
  };

  const toggleChildBatchSelection = (
    mode: AppMode,
    isParentSelected: boolean,
    children: CategoryChildItem[],
    select: boolean
  ) => {
    const eligible = children.filter((c) => !isPathProtected(c.path));
    if (eligible.length === 0) return;
    if (isParentSelected) {
      setExcludedChildPaths((prev) => {
        const next = { ...prev };
        eligible.forEach((c) => {
          const key = childSelKey(mode, c.path);
          if (select) delete next[key];
          else next[key] = true;
        });
        return next;
      });
    } else {
      setSelectedChildPaths((prev) => {
        const next = { ...prev };
        eligible.forEach((c) => {
          const key = childSelKey(mode, c.path);
          if (select) next[key] = true;
          else delete next[key];
        });
        return next;
      });
    }
  };

  // Purge selected quick clean categories & specific children
  const handlePurgeQuickClean = async () => {
    if (isPurging || !quickCleanResult) return;
    const originDrive = selectedPath;
    const originKey = normalizeDriveKey(originDrive);
    setIsPurging(true);
    setPurgeSuccessMsg(null);
    try {
      const fullCategoryIds: string[] = [];
      const excludedPathsForPurge: string[] = [];
      const specificPathsToPurge: string[] = [];

      const isQuickCleanCategoryProtected = (cat: { id: string; path: string; paths?: string[] }): boolean => {
        if (cat.paths && cat.paths.length > 0) {
          return cat.paths.every((p) => isPathProtected(p));
        }
        return cat.id !== 'browser_cache' && !!cat.path && isPathProtected(cat.path);
      };

      quickCleanResult.categories.forEach((cat) => {
        if (isQuickCleanCategoryProtected(cat)) return;
        const isParentSelected = !!selectedCleanCategories[cat.id];
        const children = categoryChildren[cat.id] || [];

        if (isParentSelected) {
          fullCategoryIds.push(cat.id);
          children
            .filter((c) => excludedChildPaths[childSelKey('quick_clean', c.path)] || isPathProtected(c.path))
            .forEach((c) => excludedPathsForPurge.push(c.path));
        } else {
          children
            .filter((c) => selectedChildPaths[childSelKey('quick_clean', c.path)] && !isPathProtected(c.path))
            .forEach((c) => specificPathsToPurge.push(c.path));
        }
      });

      if (fullCategoryIds.length === 0 && specificPathsToPurge.length === 0) return;

      let totalFreed = 0;
      let totalFiles = 0;

      if (fullCategoryIds.length > 0) {
        const [freedBytes, removedFiles]: [number, number] = await invoke('quick_clean_purge', {
          drive: originDrive,
          categoryIds: fullCategoryIds,
          excludedPaths: excludedPathsForPurge,
          protectedPaths: settings.protectedPaths,
        });
        totalFreed += freedBytes;
        totalFiles += removedFiles;
      }

      if (specificPathsToPurge.length > 0) {
        const [freedBytes, removedFiles]: [number, number] = await invoke('purge_specific_paths', {
          paths: specificPathsToPurge,
          protectedPaths: settings.protectedPaths,
        });
        totalFreed += freedBytes;
        totalFiles += removedFiles;
      }

      const msg =
        totalFiles === 0 && totalFreed === 0
          ? 'No files were removed — selected items may be locked or require administrator permissions.'
          : `Successfully cleaned ${formatBytes(totalFreed)} across ${totalFiles.toLocaleString()} files!`;

      const refreshed: QuickCleanResult = await invoke('quick_clean_scan', {
        drive: originDrive,
        protectedPaths: settings.protectedPaths,
      });
      const existingSnap = driveCacheRef.current[originKey] || createEmptyDriveSnapshot();
      commitDrivePatch(
        originKey,
        {
          purgeSuccessMsg: msg,
          quickCleanResult: refreshed,
          selectedCleanCategories: {},
          expandedCategories: omitModeEntries(existingSnap.expandedCategories, 'quick_clean'),
          categoryChildren: omitModeEntries(existingSnap.categoryChildren, 'quick_clean'),
          selectedChildPaths: omitChildModeEntries(existingSnap.selectedChildPaths, 'quick_clean'),
          excludedChildPaths: omitChildModeEntries(existingSnap.excludedChildPaths, 'quick_clean'),
        },
        () => {
          setPurgeSuccessMsg(msg);
          setQuickCleanResult(refreshed);
          setSelectedCleanCategories({});
          clearChildStateForMode('quick_clean');
        }
      );
      await refreshDrives();
    } catch (err) {
      console.error('Purge error:', err);
      const errMsg = `Clean failed: ${String(err)}`;
      commitDrivePatch(originKey, { purgeSuccessMsg: errMsg }, () => setPurgeSuccessMsg(errMsg));
    } finally {
      setIsPurging(false);
    }
  };

  // Purge selected deep clean categories & specific children
  const handlePurgeDeepClean = async () => {
    if (isDeepPurging || !deepCleanResult) return;
    const originDrive = selectedPath;
    const originKey = normalizeDriveKey(originDrive);
    setIsDeepPurging(true);
    setDeepPurgeSuccessMsg(null);
    try {
      const fullCategoryIds: string[] = [];
      const excludedPathsForPurge: string[] = [];
      const specificPathsToPurge: string[] = [];

      deepCleanResult.categories.forEach((cat) => {
        const isCatProtected =
          cat.paths && cat.paths.length > 0
            ? cat.paths.every((p) => isPathProtected(p))
            : !!cat.path && !cat.path.includes('(+') && isPathProtected(cat.path);
        if (isCatProtected) return;
        const isParentSelected = !!selectedDeepCleanCategories[cat.id];
        const children = categoryChildren[`deep_${cat.id}`] || [];

        if (isParentSelected) {
          fullCategoryIds.push(cat.id);
          children
            .filter((c) => excludedChildPaths[childSelKey('deep_clean', c.path)] || isPathProtected(c.path))
            .forEach((c) => excludedPathsForPurge.push(c.path));
        } else {
          children
            .filter((c) => selectedChildPaths[childSelKey('deep_clean', c.path)] && !isPathProtected(c.path))
            .forEach((c) => specificPathsToPurge.push(c.path));
        }
      });

      if (fullCategoryIds.length === 0 && specificPathsToPurge.length === 0) return;

      let totalFreed = 0;
      let totalFiles = 0;

      if (fullCategoryIds.length > 0) {
        const [freedBytes, removedFiles]: [number, number] = await invoke('deep_clean_purge', {
          drive: originDrive,
          categoryIds: fullCategoryIds,
          excludedPaths: excludedPathsForPurge,
          protectedPaths: settings.protectedPaths,
        });
        totalFreed += freedBytes;
        totalFiles += removedFiles;
      }

      if (specificPathsToPurge.length > 0) {
        const [freedBytes, removedFiles]: [number, number] = await invoke('purge_specific_paths', {
          paths: specificPathsToPurge,
          protectedPaths: settings.protectedPaths,
        });
        totalFreed += freedBytes;
        totalFiles += removedFiles;
      }

      const msg =
        totalFiles === 0 && totalFreed === 0
          ? 'No files were removed — selected items may be locked or require administrator permissions.'
          : `Successfully deep cleaned ${formatBytes(totalFreed)} across ${totalFiles.toLocaleString()} files!`;

      const refreshed: QuickCleanResult = await invoke('deep_clean_scan', {
        drive: originDrive,
        protectedPaths: settings.protectedPaths,
      });
      const existingSnap = driveCacheRef.current[originKey] || createEmptyDriveSnapshot();
      commitDrivePatch(
        originKey,
        {
          deepPurgeSuccessMsg: msg,
          deepCleanResult: refreshed,
          selectedDeepCleanCategories: {},
          expandedCategories: omitModeEntries(existingSnap.expandedCategories, 'deep_clean'),
          categoryChildren: omitModeEntries(existingSnap.categoryChildren, 'deep_clean'),
          selectedChildPaths: omitChildModeEntries(existingSnap.selectedChildPaths, 'deep_clean'),
          excludedChildPaths: omitChildModeEntries(existingSnap.excludedChildPaths, 'deep_clean'),
        },
        () => {
          setDeepPurgeSuccessMsg(msg);
          setDeepCleanResult(refreshed);
          setSelectedDeepCleanCategories({});
          clearChildStateForMode('deep_clean');
        }
      );
      await refreshDrives();
    } catch (err) {
      console.error('Deep clean purge error:', err);
      const errMsg = `Deep clean failed: ${String(err)}`;
      commitDrivePatch(originKey, { deepPurgeSuccessMsg: errMsg }, () =>
        setDeepPurgeSuccessMsg(errMsg)
      );
    } finally {
      setIsDeepPurging(false);
    }
  };

  // Purge selected dev clean items & specific children
  const handlePurgeDevClean = async () => {
    if (isDevPurging || !devCleanResult) return;
    const originDrive = selectedPath;
    const originKey = normalizeDriveKey(originDrive);
    setIsDevPurging(true);
    setDevPurgeSuccessMsg(null);
    try {
      const fullPaths: string[] = [];
      const excludedPathsForPurge: string[] = [];
      const specificPathsToPurge: string[] = [];

      devCleanResult.items.forEach((item) => {
        if (isPathProtected(item.path)) return;
        const isParentSelected = !!selectedDevItems[item.path];
        const children = categoryChildren[item.id] || [];

        if (isParentSelected) {
          fullPaths.push(item.path);
          children
            .filter((c) => excludedChildPaths[childSelKey('dev_clean', c.path)] || isPathProtected(c.path))
            .forEach((c) => excludedPathsForPurge.push(c.path));
        } else {
          children
            .filter((c) => selectedChildPaths[childSelKey('dev_clean', c.path)] && !isPathProtected(c.path))
            .forEach((c) => specificPathsToPurge.push(c.path));
        }
      });

      if (fullPaths.length === 0 && specificPathsToPurge.length === 0) return;

      let totalFreed = 0;
      let totalFiles = 0;

      if (fullPaths.length > 0) {
        const [freedBytes, removedFiles]: [number, number] = await invoke('dev_clean_purge', {
          itemPaths: fullPaths,
          excludedPaths: excludedPathsForPurge,
          protectedPaths: settings.protectedPaths,
        });
        totalFreed += freedBytes;
        totalFiles += removedFiles;
      }

      if (specificPathsToPurge.length > 0) {
        const [freedBytes, removedFiles]: [number, number] = await invoke('purge_specific_paths', {
          paths: specificPathsToPurge,
          protectedPaths: settings.protectedPaths,
        });
        totalFreed += freedBytes;
        totalFiles += removedFiles;
      }

      const msg =
        totalFiles === 0 && totalFreed === 0
          ? 'No files were removed — selected items may be locked or in use by an editor.'
          : `Successfully purged ${formatBytes(totalFreed)} across ${totalFiles.toLocaleString()} build files!`;

      const refreshed: DevCleanResult = await invoke('dev_clean_scan', {
        drive: originDrive,
        protectedPaths: settings.protectedPaths,
      });
      const existingSnap = driveCacheRef.current[originKey] || createEmptyDriveSnapshot();
      commitDrivePatch(
        originKey,
        {
          devPurgeSuccessMsg: msg,
          devCleanResult: refreshed,
          selectedDevItems: {},
          expandedCategories: omitModeEntries(existingSnap.expandedCategories, 'dev_clean'),
          categoryChildren: omitModeEntries(existingSnap.categoryChildren, 'dev_clean'),
          selectedChildPaths: omitChildModeEntries(existingSnap.selectedChildPaths, 'dev_clean'),
          excludedChildPaths: omitChildModeEntries(existingSnap.excludedChildPaths, 'dev_clean'),
        },
        () => {
          setDevPurgeSuccessMsg(msg);
          setDevCleanResult(refreshed);
          setSelectedDevItems({});
          clearChildStateForMode('dev_clean');
        }
      );
      await refreshDrives();
    } catch (err) {
      console.error('Dev purge error:', err);
      const errMsg = `Dev purge failed: ${String(err)}`;
      commitDrivePatch(originKey, { devPurgeSuccessMsg: errMsg }, () =>
        setDevPurgeSuccessMsg(errMsg)
      );
    } finally {
      setIsDevPurging(false);
    }
  };

  // Purge selected duplicate files
  const handlePurgeDuplicates = async () => {
    if (isDupPurging || !duplicateResult) return;
    const originDrive = selectedPath;
    const originKey = normalizeDriveKey(originDrive);
    setIsDupPurging(true);
    setDupPurgeSuccessMsg(null);
    try {
      const activePaths = Object.keys(selectedDuplicateFiles).filter(
        (k) => selectedDuplicateFiles[k] && !isPathProtected(k)
      );
      if (activePaths.length === 0) return;

      const [freedBytes, removedFiles]: [number, number] = await invoke('duplicate_purge', {
        filePaths: activePaths,
      });

      const msg =
        removedFiles === 0 && freedBytes === 0
          ? 'No files were moved to Recycle Bin — selected duplicates may be locked or missing.'
          : `Moved ${removedFiles.toLocaleString()} duplicate files (${formatBytes(freedBytes)}) to Recycle Bin!`;

      const refreshed: DuplicateFinderResult = await invoke('duplicate_scan', {
        drive: originDrive,
        protectedPaths: settings.protectedPaths,
      });
      commitDrivePatch(
        originKey,
        {
          dupPurgeSuccessMsg: msg,
          duplicateResult: refreshed,
          selectedDuplicateFiles: {},
        },
        () => {
          setDupPurgeSuccessMsg(msg);
          setDuplicateResult(refreshed);
          setSelectedDuplicateFiles({});
        }
      );
      await refreshDrives();
    } catch (err) {
      console.error('Duplicate purge error:', err);
      const errMsg = `Duplicate cleanup failed: ${String(err)}`;
      commitDrivePatch(originKey, { dupPurgeSuccessMsg: errMsg }, () =>
        setDupPurgeSuccessMsg(errMsg)
      );
    } finally {
      setIsDupPurging(false);
    }
  };

  // Global keyboard shortcuts (Enter to scan)
  useEffect(() => {
    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.repeat || isEditableEventTarget(e.target)) return;
      const el = e.target as HTMLElement | null;
      if (el?.closest('button, a, [role="button"]')) return;

      if (e.key === 'Enter' && !isScanning) {
        if (activeMode === 'explorer' && summary === null) {
          e.preventDefault();
          handleStartScan();
        } else if (activeMode === 'quick_clean' && quickCleanResult === null) {
          e.preventDefault();
          handleStartScan();
        } else if (activeMode === 'browser_cache' && browserCacheResult === null) {
          e.preventDefault();
          handleStartScan();
        } else if (activeMode === 'deep_clean' && deepCleanResult === null) {
          e.preventDefault();
          handleStartScan();
        } else if (activeMode === 'dev_clean' && devCleanResult === null) {
          e.preventDefault();
          handleStartScan();
        } else if (activeMode === 'duplicates' && duplicateResult === null) {
          e.preventDefault();
          handleStartScan();
        } else if (activeMode === 'space_saver' && spaceSaverResult === null) {
          e.preventDefault();
          handleStartScan();
        }
      }
    };

    window.addEventListener('keydown', handleKeyDown);
    return () => window.removeEventListener('keydown', handleKeyDown);
  }, [
    isScanning,
    summary,
    activeMode,
    quickCleanResult,
    browserCacheResult,
    deepCleanResult,
    devCleanResult,
    duplicateResult,
    spaceSaverResult,
    handleStartScan,
  ]);

  // Prevent default browser context menu globally
  useEffect(() => {
    const handleContextMenu = (e: MouseEvent) => {
      e.preventDefault();
    };
    window.addEventListener('contextmenu', handleContextMenu);
    return () => window.removeEventListener('contextmenu', handleContextMenu);
  }, []);

  const handleSelectDrive = async (drivePath: string) => {
    const nextKey = normalizeDriveKey(drivePath);
    const activeTargetKey = normalizeDriveKey(selectedPathRef.current);

    if (activeTargetKey === nextKey && committedDriveKeyRef.current === nextKey) {
      return;
    }

    // Only write React state into the drive whose snapshot currently occupies React state
    const committedKey = committedDriveKeyRef.current;
    if (committedKey) {
      driveCacheRef.current[committedKey] = {
        summary,
        explorerErrorMsg,
        selectedCategory,
        quickCleanResult,
        selectedCleanCategories,
        purgeSuccessMsg,
        deepCleanResult,
        selectedDeepCleanCategories,
        deepPurgeSuccessMsg,
        devCleanResult,
        selectedDevItems,
        devPurgeSuccessMsg,
        duplicateResult,
        selectedDuplicateFiles,
        dupPurgeSuccessMsg,
        collapsedDupGroups,
        spaceSaverResult,
        selectedSpaceSaverItems,
        compressSuccessMsg,
        expandedCategories,
        categoryChildren,
        selectedChildPaths,
        excludedChildPaths,
      };
    }

    const seq = ++driveSwitchSeqRef.current;
    const cached = driveCacheRef.current[nextKey];
    setSelectedPath(drivePath);
    selectedPathRef.current = drivePath;
    setProgress(null);
    setLoadingChildren({});

    try {
      const backendSummary = await invoke<ScanSummary | null>('switch_active_drive', {
        drive: drivePath,
      });
      if (seq !== driveSwitchSeqRef.current || normalizeDriveKey(selectedPathRef.current) !== nextKey) {
        return;
      }

      applyDriveSnapshotToState(nextKey, cached, backendSummary);
      setDriveSyncKey(drivePath);
    } catch (err) {
      console.error('Failed to switch active drive cache:', err);
    }
  };

  const currentDrive = drives.find(
    (d) => d.mount_point.toLowerCase() === selectedPath.toLowerCase()
  ) || drives[0];

  const isScanned = summary !== null;

  // Compute total selected size for Quick Clean (including granular child selection)
  const totalSelectedCleanSize = quickCleanResult
    ? quickCleanResult.categories.reduce((sum, cat) => {
        const catProtected =
          cat.paths && cat.paths.length > 0
            ? cat.paths.every((p) => isPathProtected(p))
            : cat.id !== 'browser_cache' && !!cat.path && isPathProtected(cat.path);
        if (catProtected) return sum;
        if (selectedCleanCategories[cat.id]) {
          const excludedBytes = (categoryChildren[cat.id] || [])
            .filter((c) => excludedChildPaths[childSelKey('quick_clean', c.path)] || isPathProtected(c.path))
            .reduce((cSum, c) => cSum + c.size_bytes, 0);
          return sum + Math.max(0, cat.size_bytes - excludedBytes);
        } else {
          const childBytes = (categoryChildren[cat.id] || [])
            .filter((c) => selectedChildPaths[childSelKey('quick_clean', c.path)] && !isPathProtected(c.path))
            .reduce((cSum, c) => cSum + c.size_bytes, 0);
          return sum + childBytes;
        }
      }, 0)
    : 0;

  // Compute total selected size for Deep Clean
  const totalSelectedDeepCleanSize = deepCleanResult
    ? deepCleanResult.categories.reduce((sum, cat) => {
        const catProtected =
          cat.paths && cat.paths.length > 0
            ? cat.paths.every((p) => isPathProtected(p))
            : !!cat.path && !cat.path.includes('(+') && isPathProtected(cat.path);
        if (catProtected) return sum;
        const children = categoryChildren[`deep_${cat.id}`] || [];
        if (selectedDeepCleanCategories[cat.id]) {
          const excludedBytes = children
            .filter((c) => excludedChildPaths[childSelKey('deep_clean', c.path)] || isPathProtected(c.path))
            .reduce((cSum, c) => cSum + c.size_bytes, 0);
          return sum + Math.max(0, cat.size_bytes - excludedBytes);
        } else {
          const childBytes = children
            .filter((c) => selectedChildPaths[childSelKey('deep_clean', c.path)] && !isPathProtected(c.path))
            .reduce((cSum, c) => cSum + c.size_bytes, 0);
          return sum + childBytes;
        }
      }, 0)
    : 0;

  // Compute total selected size for Dev Cleaner
  const totalSelectedDevSize = devCleanResult
    ? devCleanResult.items.reduce((sum, item) => {
        if (isPathProtected(item.path)) return sum;
        if (selectedDevItems[item.path]) {
          const excludedBytes = (categoryChildren[item.id] || [])
            .filter((c) => excludedChildPaths[childSelKey('dev_clean', c.path)] || isPathProtected(c.path))
            .reduce((cSum, c) => cSum + c.size_bytes, 0);
          return sum + Math.max(0, item.size_bytes - excludedBytes);
        } else {
          const childBytes = (categoryChildren[item.id] || [])
            .filter((c) => selectedChildPaths[childSelKey('dev_clean', c.path)] && !isPathProtected(c.path))
            .reduce((cSum, c) => cSum + c.size_bytes, 0);
          return sum + childBytes;
        }
      }, 0)
    : 0;

  // Compute total selected size for Duplicate Finder
  const totalSelectedDuplicateSize = duplicateResult
    ? duplicateResult.groups.reduce((sum, group) => {
        const groupWasted = group.files
          .filter((f) => selectedDuplicateFiles[f.path] && !isPathProtected(f.path))
          .reduce((fSum, f) => fSum + f.size_bytes, 0);
        return sum + groupWasted;
      }, 0)
    : 0;

  // Space Saver handlers & calculations
  const toggleSpaceSaverItem = (id: string, itemPath: string) => {
    if (isPathProtected(itemPath)) return;
    setSelectedSpaceSaverItems((prev) => ({
      ...prev,
      [id]: !prev[id],
    }));
  };

  const selectedSpaceSaverCount = spaceSaverResult
    ? spaceSaverResult.items.filter(
        (i) => selectedSpaceSaverItems[i.id] && !isPathProtected(i.path)
      ).length
    : 0;

  const totalSelectedSavingsSize = spaceSaverResult
    ? spaceSaverResult.items
        .filter((i) => selectedSpaceSaverItems[i.id] && !isPathProtected(i.path))
        .reduce((sum, i) => sum + i.estimated_savings_bytes, 0)
    : 0;

  const handleCompressSpaceSaver = async () => {
    if (!spaceSaverResult || isCompressing || selectedSpaceSaverCount === 0) return;
    const originDrive = selectedPath;
    const originKey = normalizeDriveKey(originDrive);
    const pathsToCompress = spaceSaverResult.items
      .filter((i) => selectedSpaceSaverItems[i.id] && !isPathProtected(i.path))
      .map((i) => i.path);

    if (pathsToCompress.length === 0) return;

    setIsCompressing(true);
    setCompressSuccessMsg(null);

    try {
      const options: SpaceSaverCompressOptions = {
        paths: pathsToCompress,
        mode: spaceSaverMode,
        remove_original: spaceSaverMode === 'zip' && spaceSaverRemoveOriginal,
        protected_paths: settings.protectedPaths,
      };

      const result: SpaceSaverCompressResult = await invoke('space_saver_compress', { options });
      const freedFormatted = result.freed_bytes > 0 ? ` Freed ${formatBytes(result.freed_bytes)}.` : '';
      const msg = `${result.message}${freedFormatted}`;
      const updated: SpaceSaverResult = await invoke('space_saver_scan', {
        drive: originDrive,
        protectedPaths: settings.protectedPaths,
      });
      const existingSnap = driveCacheRef.current[originKey] || createEmptyDriveSnapshot();
      const nextExpanded = omitModeEntries(existingSnap.expandedCategories, 'space_saver');
      const nextChildren = omitModeEntries(existingSnap.categoryChildren, 'space_saver');
      commitDrivePatch(
        originKey,
        {
          compressSuccessMsg: msg,
          spaceSaverResult: updated,
          selectedSpaceSaverItems: {},
          expandedCategories: nextExpanded,
          categoryChildren: nextChildren,
        },
        () => {
          setCompressSuccessMsg(msg);
          setSpaceSaverResult(updated);
          setSelectedSpaceSaverItems({});
          clearChildStateForMode('space_saver');
        }
      );
      await refreshDrives();
    } catch (err) {
      console.error('Compression error:', err);
      const errMsg = 'Failed to compress selected items. Please check folder permissions.';
      commitDrivePatch(originKey, { compressSuccessMsg: errMsg }, () => setCompressSuccessMsg(errMsg));
    } finally {
      setIsCompressing(false);
    }
  };

  // Browser Cache handlers
  const handleChangeBrowserRetentionDays = async (days: number) => {
    setBrowserPurgeMsg(null);
    await runBrowserCacheScan(days);
  };

  const handleToggleBrowserTarget = (target: BrowserCacheTarget) => {
    if (!target.can_delete) return;
    const sz = browserRetentionDays > 0 ? target.eligible_size_bytes : target.size_bytes;
    if (sz === 0) return;
    setSelectedBrowserTargets((prev) => ({
      ...prev,
      [target.id]: !prev[target.id],
    }));
  };

  const handleSetBrowserTargetIds = (ids: string[], selected: boolean) => {
    setSelectedBrowserTargets((prev) => {
      const next = { ...prev };
      ids.forEach((id) => {
        if (selected) {
          next[id] = true;
        } else {
          delete next[id];
        }
      });
      return next;
    });
  };

  const handleToggleBrowserOrigin = (path: string) => {
    setSelectedBrowserOrigins((prev) => ({
      ...prev,
      [path]: !prev[path],
    }));
  };

  const handlePurgeSelectedBrowserTargets = async (paths: string[]) => {
    if (!browserCacheResult || isBrowserPurging || paths.length === 0) return;

    setIsBrowserPurging(true);
    setBrowserPurgeMsg(null);
    try {
      const res: BrowserCachePurgeResult = await invoke('browser_cache_purge', {
        paths,
        retentionDays: browserRetentionDays,
        removeOriginDirs: false,
        protectedPaths: settings.protectedPaths,
      });
      const freedTxt = formatBytes(res.freed_bytes);
      const lockedTxt =
        res.skipped_locked_files > 0
          ? ` • Skipped ${res.skipped_locked_files} locked files (${formatBytes(res.skipped_locked_bytes)})`
          : '';
      setBrowserPurgeMsg(`Freed ${freedTxt} (${res.removed_files.toLocaleString()} files)${lockedTxt}`);
      await runBrowserCacheScan(browserRetentionDays);
      await refreshDrives();
    } catch (err) {
      console.error('Browser cache purge error:', err);
      setBrowserPurgeMsg('Failed to purge selected browser caches.');
    } finally {
      setIsBrowserPurging(false);
    }
  };

  const handlePurgeSelectedBrowserOrigins = async (paths: string[]) => {
    if (!browserCacheResult || isBrowserPurging || paths.length === 0) return;

    setIsBrowserPurging(true);
    setBrowserPurgeMsg(null);
    try {
      const res: BrowserCachePurgeResult = await invoke('browser_cache_purge', {
        paths,
        retentionDays: 0,
        removeOriginDirs: true,
        protectedPaths: settings.protectedPaths,
      });
      const freedTxt = formatBytes(res.freed_bytes);
      const lockedTxt =
        res.skipped_locked_files > 0
          ? ` • Skipped ${res.skipped_locked_files} locked files (${formatBytes(res.skipped_locked_bytes)})`
          : '';
      setBrowserPurgeMsg(`Cleared ${freedTxt} across selected site origins${lockedTxt}`);
      await runBrowserCacheScan(browserRetentionDays);
      await refreshDrives();
    } catch (err) {
      console.error('Browser origin purge error:', err);
      setBrowserPurgeMsg('Failed to clear selected site origins.');
    } finally {
      setIsBrowserPurging(false);
    }
  };

  const handleCompressBrowserPaths = async (paths: string[]) => {
    if (isBrowserCompressing || paths.length === 0) return;
    setIsBrowserCompressing(true);
    setBrowserPurgeMsg(null);
    try {
      const [, , msg]: [number, number, string] = await invoke('browser_cache_compress', {
        paths,
        protectedPaths: settings.protectedPaths,
      });
      setBrowserPurgeMsg(msg);
      await runBrowserCacheScan(browserRetentionDays);
      await refreshDrives();
    } catch (err) {
      console.error('Browser cache compress error:', err);
      setBrowserPurgeMsg('Failed to apply NTFS compression.');
    } finally {
      setIsBrowserCompressing(false);
    }
  };

  const handleCloseBrowserGracefully = async (browserId: string) => {
    if (closingBrowserId) return;
    setClosingBrowserId(browserId);
    setBrowserPurgeMsg(null);
    try {
      const res: BrowserProcessActionResult = await invoke('close_browser_gracefully', {
        browserId,
      });
      setBrowserPurgeMsg(res.message);
      await runBrowserCacheScan(browserRetentionDays);
    } catch (err) {
      console.error('Close browser error:', err);
      setBrowserPurgeMsg('Failed to send close signal to browser.');
    } finally {
      setClosingBrowserId(null);
    }
  };

  const isCurrentViewScanning =
    isScanning &&
    (!scanningScope ||
      (scanningScope.mode === activeMode &&
        (scanningScope.mode === 'browser_cache' ||
          scanningScope.driveKey === normalizeDriveKey(selectedPath))));

  const renderToolRescanButton = (busy: boolean) => (
    <button
      type="button"
      className="view-toggle-pill rescan-toolbar-btn"
      disabled={isScanning || busy}
      onClick={handleStartScan}
      title={`Rescan ${selectedPath}`}
    >
      <RefreshCw size={13} className={`view-icon ${isCurrentViewScanning ? 'spin-icon' : ''}`} />
      <span>Rescan</span>
    </button>
  );

  const renderStatusBanner = (msg: string | null) => {
    if (!msg) return null;
    const isWarning =
      /^(failed|scan failed|clean failed|deep clean failed|dev purge failed|duplicate cleanup failed|no files were|no items could)/i.test(
        msg.trim()
      ) || /skipped \d+ locked|locked\/kept|could not be moved to recycle bin/i.test(msg);
    return (
      <div
        className="clean-success-banner"
        style={isWarning ? { borderColor: '#f59e0b', color: '#fde68a' } : undefined}
      >
        {isWarning ? <AlertTriangle size={16} /> : <CheckCircle2 size={16} />}
        <span>{msg}</span>
      </div>
    );
  };

  const renderToolView = () => {
    switch (activeMode) {
      case 'quick_clean':
        return (
          <div className="tool-view-container">
            {isCurrentViewScanning && quickCleanResult === null ? (
              <div className="tool-view-content">
                <div className="tool-hero-box">
                  <div className="tool-hero-icon">
                    <Loader2 size={30} className="spin-icon" />
                  </div>
                  <h2 className="tool-hero-title">Scanning Junk & Cache Files</h2>
                  <p className="tool-hero-desc">
                    Checking temporary application caches, Windows update scraps, crash logs, and browser caches...
                  </p>
                </div>
              </div>
            ) : quickCleanResult === null ? (
              <div className="tool-view-content">
                <div className="tool-hero-box">
                  <div className="tool-hero-icon">
                    <Sparkles size={30} />
                  </div>
                  <h2 className="tool-hero-title">Quick System & Temp Cleaner</h2>
                  <p className="tool-hero-desc">
                    Safely purge temporary files, Windows update downloads, crash reports,
                    and browser web caches with zero impact to your system.
                  </p>
                  {purgeSuccessMsg && (
                    <div className="clean-success-banner" style={{ marginBottom: 14, borderColor: '#ef4444', color: '#fca5a5' }}>
                      <AlertTriangle size={15} />
                      <span>{purgeSuccessMsg}</span>
                    </div>
                  )}
                  <button
                    type="button"
                    className="canvas-hero-btn-filled"
                    disabled={isScanning}
                    onClick={handleStartScan}
                  >
                    <Sparkles size={16} />
                    <span>Scan Junk Files</span>
                  </button>
                </div>
              </div>
            ) : (
              <div className="quick-clean-results">
                <div className="clean-results-topbar" onWheel={handleHorizontalToolbarWheel}>
                  <div className="clean-topbar-left">
                    <span className="clean-total-badge">
                      <Sparkles size={14} />
                      <span>{formatBytes(totalSelectedCleanSize)} Selected</span>
                    </span>
                    <span className="clean-scan-meta">
                      Discovered {formatBytes(quickCleanResult.total_size_bytes)} ({quickCleanResult.total_files.toLocaleString()} files) in {quickCleanResult.elapsed_ms}ms
                    </span>
                  </div>
                  <div className="clean-topbar-right">
                    {renderToolRescanButton(isPurging)}
                    <button
                      type="button"
                      className="clean-purge-btn"
                      disabled={isPurging || isScanning || totalSelectedCleanSize === 0}
                      onClick={handlePurgeQuickClean}
                    >
                      {isPurging ? (
                        <>
                          <Loader2 size={14} className="spin-icon" />
                          <span>Cleaning...</span>
                        </>
                      ) : (
                        <>
                          <Trash2 size={14} />
                          <span>Clean</span>
                        </>
                      )}
                    </button>
                  </div>
                </div>

                {renderStatusBanner(purgeSuccessMsg)}

                <div className="clean-items-scroll">
                  {quickCleanResult.categories.map((cat) => {
                    const catProtected =
                      cat.paths && cat.paths.length > 0
                        ? cat.paths.every((p) => isPathProtected(p))
                        : cat.id !== 'browser_cache' && !!cat.path && isPathProtected(cat.path);
                    const isParentSelected = !catProtected && !!selectedCleanCategories[cat.id];
                    const children = categoryChildren[cat.id] || [];
                    const hasSpecificChildren =
                      children.length > 0 &&
                      !isParentSelected &&
                      children.some(
                        (c) =>
                          !isPathProtected(c.path) &&
                          selectedChildPaths[childSelKey('quick_clean', c.path)]
                      );

                    return (
                      <FolderCard
                        key={cat.id}
                        itemKey={`quick_clean_${cat.id}`}
                        title={cat.name}
                        description={cat.description}
                        path={cat.path}
                        tooltip={cat.path || cat.description}
                        badges={catProtected ? <span className="clean-ratio-badge">Protected</span> : undefined}
                        sizeText={formatBytes(cat.size_bytes)}
                        subText={cat.file_count > 0 ? `${cat.file_count.toLocaleString()} files` : 'Clean'}
                        isSelected={isParentSelected || hasSpecificChildren}
                        isEmpty={cat.size_bytes === 0 || catProtected}
                        canExpand={cat.size_bytes > 0 && (!!cat.path || (cat.paths && cat.paths.length > 0))}
                        reserveChevronSpace={true}
                        isExpanded={!!expandedCategories[cat.id]}
                        isLoadingChildren={!!loadingChildren[cat.id]}
                        emptyChildrenText="Folder is clean or items locked by running processes"
                        onSelect={() => {
                          if (catProtected) return;
                          toggleCategoryWithChildren(
                            'quick_clean',
                            selectedCleanCategories,
                            setSelectedCleanCategories,
                            cat.id,
                            cat.id,
                            cat.size_bytes
                          );
                        }}
                        onToggleExpand={() => toggleExpandCategory('quick_clean', cat.id, cat.path, undefined, cat.paths)}
                        childrenItems={children}
                        isChildSelected={(child) =>
                          !isPathProtected(child.path) &&
                          (isParentSelected
                            ? !excludedChildPaths[childSelKey('quick_clean', child.path)]
                            : !!selectedChildPaths[childSelKey('quick_clean', child.path)])
                        }
                        onToggleChild={(child) => toggleChildSelection('quick_clean', isParentSelected, child)}
                        onToggleChildBatch={(batch, select) =>
                          toggleChildBatchSelection('quick_clean', isParentSelected, batch, select)
                        }
                      />
                    );
                  })}
                </div>
              </div>
            )}
          </div>
        );

      case 'browser_cache':
        return (
          <BrowserCacheView
            result={browserCacheResult}
            isScanning={isCurrentViewScanning}
            isAnyScanBusy={isScanning}
            retentionDays={browserRetentionDays}
            onChangeRetentionDays={handleChangeBrowserRetentionDays}
            onStartScan={handleStartScan}
            selectedTargetIds={selectedBrowserTargets}
            onToggleTarget={handleToggleBrowserTarget}
            onSetTargetIds={handleSetBrowserTargetIds}
            selectedOriginPaths={selectedBrowserOrigins}
            onToggleOrigin={handleToggleBrowserOrigin}
            onClearOrigins={() => setSelectedBrowserOrigins({})}
            isPurging={isBrowserPurging}
            isCompressing={isBrowserCompressing}
            closingBrowserId={closingBrowserId}
            purgeResultMsg={browserPurgeMsg}
            onPurgeSelectedTargets={handlePurgeSelectedBrowserTargets}
            onPurgeSelectedOrigins={handlePurgeSelectedBrowserOrigins}
            onCompressPaths={handleCompressBrowserPaths}
            onCloseBrowser={handleCloseBrowserGracefully}
            protectedPaths={settings.protectedPaths}
          />
        );

      case 'dev_clean':
        return (
          <div className="tool-view-container">
            {isCurrentViewScanning && devCleanResult === null ? (
              <div className="tool-view-content">
                <div className="tool-hero-box">
                  <div className="tool-hero-icon">
                    <Loader2 size={30} className="spin-icon" />
                  </div>
                  <h2 className="tool-hero-title">Scanning Developer Projects</h2>
                  <p className="tool-hero-desc">
                    Locating heavy node_modules, Rust target folders, Python .venv environments, and build caches...
                  </p>
                </div>
              </div>
            ) : devCleanResult === null ? (
              <div className="tool-view-content">
                <div className="tool-hero-box">
                  <div className="tool-hero-icon">
                    <Terminal size={30} />
                  </div>
                  <h2 className="tool-hero-title">Developer Build Artifact Cleaner</h2>
                  <p className="tool-hero-desc">
                    Scan and reclaim gigabytes from unused <code>node_modules</code>, Rust <code>target/</code>,
                    Python <code>.venv</code>, and build caches across your projects.
                  </p>
                  {devPurgeSuccessMsg && (
                    <div className="clean-success-banner" style={{ marginBottom: 14, borderColor: '#ef4444', color: '#fca5a5' }}>
                      <AlertTriangle size={15} />
                      <span>{devPurgeSuccessMsg}</span>
                    </div>
                  )}
                  <button
                    type="button"
                    className="canvas-hero-btn-filled"
                    disabled={isScanning}
                    onClick={handleStartScan}
                  >
                    <Terminal size={16} />
                    <span>Scan Projects</span>
                  </button>
                </div>
              </div>
            ) : (
              <div className="quick-clean-results">
                <div className="clean-results-topbar" onWheel={handleHorizontalToolbarWheel}>
                  <div className="clean-topbar-left">
                    <span className="clean-total-badge">
                      <Terminal size={14} />
                      <span>{formatBytes(totalSelectedDevSize)} Selected</span>
                    </span>
                    <span className="clean-scan-meta">
                      Discovered {devCleanResult.total_artifacts} project build targets ({formatBytes(devCleanResult.total_size_bytes)}) in {devCleanResult.elapsed_ms}ms
                    </span>
                  </div>
                  <div className="clean-topbar-right">
                    {renderToolRescanButton(isDevPurging)}
                    <button
                      type="button"
                      className="clean-purge-btn"
                      disabled={isDevPurging || isScanning || totalSelectedDevSize === 0}
                      onClick={handlePurgeDevClean}
                    >
                      {isDevPurging ? (
                        <>
                          <Loader2 size={14} className="spin-icon" />
                          <span>Cleaning...</span>
                        </>
                      ) : (
                        <>
                          <Trash2 size={14} />
                          <span>Clean</span>
                        </>
                      )}
                    </button>
                  </div>
                </div>

                {renderStatusBanner(devPurgeSuccessMsg)}

                <div className="clean-items-scroll">
                  {devCleanResult.items.length === 0 ? (
                    <div className="clean-empty-box">
                      <CheckCircle2 size={32} />
                      <span className="clean-empty-title">Clean! No heavy build artifacts detected.</span>
                    </div>
                  ) : (
                    devCleanResult.items.map((item) => {
                      const itemProtected = isPathProtected(item.path);
                      const isParentSelected = !itemProtected && !!selectedDevItems[item.path];
                      const children = categoryChildren[item.id] || [];
                      const hasSpecificChildren =
                        children.length > 0 &&
                        !isParentSelected &&
                        children.some(
                          (c) =>
                            !isPathProtected(c.path) &&
                            selectedChildPaths[childSelKey('dev_clean', c.path)]
                        );

                      return (
                        <FolderCard
                          key={item.id}
                          itemKey={`dev_clean_${item.id}`}
                          title={item.project_name}
                          path={item.path}
                          badges={
                            <>
                              <span className="clean-artifact-pill">{item.artifact_type}</span>
                              {itemProtected && <span className="clean-ratio-badge">Protected</span>}
                            </>
                          }
                          sizeText={formatBytes(item.size_bytes)}
                          subText={item.file_count > 0 ? `${item.file_count.toLocaleString()} files` : 'Empty'}
                          isSelected={isParentSelected || hasSpecificChildren}
                          isEmpty={itemProtected}
                          canExpand={item.size_bytes > 0 && !!item.path}
                          reserveChevronSpace={true}
                          isExpanded={!!expandedCategories[item.id]}
                          isLoadingChildren={!!loadingChildren[item.id]}
                          loadingChildrenText="Scanning project build files..."
                          emptyChildrenText="No subfolders found"
                          onSelect={() => {
                            if (itemProtected) return;
                            toggleCategoryWithChildren(
                              'dev_clean',
                              selectedDevItems,
                              setSelectedDevItems,
                              item.path,
                              item.id,
                              item.size_bytes
                            );
                          }}
                          onToggleExpand={() => toggleExpandCategory('dev_clean', item.id, item.path)}
                          childrenItems={children}
                          isChildSelected={(child) =>
                            !isPathProtected(child.path) &&
                            (isParentSelected
                              ? !excludedChildPaths[childSelKey('dev_clean', child.path)]
                              : !!selectedChildPaths[childSelKey('dev_clean', child.path)])
                          }
                          onToggleChild={(child) => toggleChildSelection('dev_clean', isParentSelected, child)}
                          onToggleChildBatch={(batch, select) =>
                            toggleChildBatchSelection('dev_clean', isParentSelected, batch, select)
                          }
                        />
                      );
                    })
                  )}
                </div>
              </div>
            )}
          </div>
        );

      case 'duplicates':
        return (
          <div className="tool-view-container">
            {isCurrentViewScanning && duplicateResult === null ? (
              <div className="tool-view-content">
                <div className="tool-hero-box">
                  <div className="tool-hero-icon">
                    <Loader2 size={30} className="spin-icon" />
                  </div>
                  <h2 className="tool-hero-title">Scanning for Duplicate Files</h2>
                  <p className="tool-hero-desc">
                    Computing sizes and partial content hashes across your libraries to group identical copies...
                  </p>
                </div>
              </div>
            ) : duplicateResult === null ? (
              <div className="tool-view-content">
                <div className="tool-hero-box">
                  <div className="tool-hero-icon">
                    <Copy size={30} />
                  </div>
                  <h2 className="tool-hero-title">Duplicate Files Finder</h2>
                  <p className="tool-hero-desc">
                    Identify duplicate files eating up space by comparing exact content hashes,
                    and reclaim storage with one click.
                  </p>
                  {dupPurgeSuccessMsg && (
                    <div className="clean-success-banner" style={{ marginBottom: 14, borderColor: '#ef4444', color: '#fca5a5' }}>
                      <AlertTriangle size={15} />
                      <span>{dupPurgeSuccessMsg}</span>
                    </div>
                  )}
                  <button
                    type="button"
                    className="canvas-hero-btn-filled"
                    disabled={isScanning}
                    onClick={handleStartScan}
                  >
                    <Copy size={16} />
                    <span>Find Duplicates</span>
                  </button>
                </div>
              </div>
            ) : (
              <div className="quick-clean-results">
                <div className="clean-results-topbar" onWheel={handleHorizontalToolbarWheel}>
                  <div className="clean-topbar-left">
                    <span className="clean-total-badge">
                      <Copy size={14} />
                      <span>{formatBytes(totalSelectedDuplicateSize)} Selected</span>
                    </span>
                    <span className="clean-scan-meta">
                      Found {duplicateResult.total_duplicate_files.toLocaleString()} redundant duplicates ({formatBytes(duplicateResult.total_wasted_bytes)} wasted) in {duplicateResult.elapsed_ms}ms
                    </span>
                  </div>
                  <div className="clean-topbar-right">
                    {renderToolRescanButton(isDupPurging)}
                    <button
                      type="button"
                      className="clean-purge-btn"
                      disabled={isDupPurging || isScanning || totalSelectedDuplicateSize === 0}
                      onClick={handlePurgeDuplicates}
                    >
                      {isDupPurging ? (
                        <>
                          <Loader2 size={14} className="spin-icon" />
                          <span>Cleaning...</span>
                        </>
                      ) : (
                        <>
                          <Trash2 size={14} />
                          <span>Clean</span>
                        </>
                      )}
                    </button>
                  </div>
                </div>

                {renderStatusBanner(dupPurgeSuccessMsg)}

                <div className="clean-items-scroll">
                  {duplicateResult.groups.length === 0 ? (
                    <div className="clean-empty-box">
                      <CheckCircle2 size={32} />
                      <span className="clean-empty-title">Zero duplicate files found. Your folders are clean!</span>
                    </div>
                  ) : (
                    duplicateResult.groups.map((group) => {
                      const isCollapsed = !!collapsedDupGroups[group.id];
                      return (
                        <div key={group.id} className="dup-group-card">
                          <div
                            role="button"
                            tabIndex={0}
                            className="dup-group-header"
                            onClick={() =>
                              setCollapsedDupGroups((prev) => ({
                                ...prev,
                                [group.id]: !prev[group.id],
                              }))
                            }
                            onKeyDown={(e) =>
                              handleKeyboardActivate(e, () =>
                                setCollapsedDupGroups((prev) => ({
                                  ...prev,
                                  [group.id]: !prev[group.id],
                                }))
                              )
                            }
                          >
                            <div className="dup-group-header-left">
                              <button
                                type="button"
                                className="clean-chevron-btn"
                                onClick={(e) => {
                                  e.stopPropagation();
                                  setCollapsedDupGroups((prev) => ({
                                    ...prev,
                                    [group.id]: !prev[group.id],
                                  }));
                                }}
                              >
                                {isCollapsed ? <ChevronRight size={14} /> : <ChevronDown size={14} />}
                              </button>
                              <span className="dup-group-filename">{group.file_name}</span>
                            </div>
                            <span className="dup-group-meta">
                              Each: {formatBytes(group.size_bytes)} • Wasting {formatBytes(group.wasted_bytes)}
                            </span>
                          </div>
                          {!isCollapsed && (
                            <div className="dup-group-files">
                              {group.files.map((file, idx) => {
                                const fileProtected = isPathProtected(file.path);
                                const isChecked = !fileProtected && !!selectedDuplicateFiles[file.path];
                                const isOriginal = idx === 0;
                                return (
                                  <div
                                    key={file.path}
                                    role="button"
                                    tabIndex={0}
                                    className={`dup-file-row ${isChecked ? 'selected-row' : ''} ${isOriginal ? 'original' : ''}`}
                                    onClick={() => {
                                      if (fileProtected) return;
                                      setSelectedDuplicateFiles((prev) => ({
                                        ...prev,
                                        [file.path]: !prev[file.path],
                                      }));
                                    }}
                                    onKeyDown={(e) =>
                                      handleKeyboardActivate(e, () => {
                                        if (fileProtected) return;
                                        setSelectedDuplicateFiles((prev) => ({
                                          ...prev,
                                          [file.path]: !prev[file.path],
                                        }));
                                      })
                                    }
                                  >
                                    <div className="dup-file-info">
                                      <File size={14} className="clean-file-icon" />
                                      <span className={`dup-role-badge ${isOriginal ? 'badge-orig' : 'badge-dup'}`}>
                                        {isOriginal ? 'Original' : 'Duplicate'}
                                      </span>
                                      <span className="dup-file-path">{file.path}</span>
                                    </div>
                                    <span className="dup-file-size">{formatBytes(file.size_bytes)}</span>
                                  </div>
                                );
                              })}
                            </div>
                          )}
                        </div>
                      );
                    })
                  )}
                </div>
              </div>
            )}
          </div>
        );

      case 'deep_clean':
        return (
          <div className="tool-view-container">
            {isCurrentViewScanning && deepCleanResult === null ? (
              <div className="tool-view-content">
                <div className="tool-hero-box">
                  <div className="tool-hero-icon">
                    <Loader2 size={30} className="spin-icon" />
                  </div>
                  <h2 className="tool-hero-title">Performing Deep System Scan</h2>
                  <p className="tool-hero-desc">
                    Scanning previous Windows installations (Windows.old), driver packages, shader caches, and crash dumps...
                  </p>
                </div>
              </div>
            ) : deepCleanResult === null ? (
              <div className="tool-view-content">
                <div className="tool-hero-box">
                  <div className="tool-hero-icon">
                    <Trash2 size={30} />
                  </div>
                  <h2 className="tool-hero-title">Deep System Cleaner</h2>
                  <p className="tool-hero-desc">
                    Reclaim massive space from previous Windows installations (<code>Windows.old</code>),
                    stale driver staging, memory dumps, shader caches, and Recycle Bin.
                  </p>
                  {deepPurgeSuccessMsg && (
                    <div className="clean-success-banner" style={{ marginBottom: 14, borderColor: '#ef4444', color: '#fca5a5' }}>
                      <AlertTriangle size={15} />
                      <span>{deepPurgeSuccessMsg}</span>
                    </div>
                  )}
                  <button
                    type="button"
                    className="canvas-hero-btn-filled"
                    disabled={isScanning}
                    onClick={handleStartScan}
                  >
                    <Trash2 size={16} />
                    <span>Deep Scan</span>
                  </button>
                </div>
              </div>
            ) : (
              <div className="quick-clean-results">
                <div className="clean-results-topbar" onWheel={handleHorizontalToolbarWheel}>
                  <div className="clean-topbar-left">
                    <span className="clean-total-badge">
                      <Trash2 size={14} />
                      <span>{formatBytes(totalSelectedDeepCleanSize)} Selected</span>
                    </span>
                    <span className="clean-scan-meta">
                      Discovered {formatBytes(deepCleanResult.total_size_bytes)} ({deepCleanResult.total_files.toLocaleString()} files) in {deepCleanResult.elapsed_ms}ms
                    </span>
                  </div>
                  <div className="clean-topbar-right">
                    {renderToolRescanButton(isDeepPurging)}
                    <button
                      type="button"
                      className="clean-purge-btn"
                      disabled={isDeepPurging || isScanning || totalSelectedDeepCleanSize === 0}
                      onClick={handlePurgeDeepClean}
                    >
                      {isDeepPurging ? (
                        <>
                          <Loader2 size={14} className="spin-icon" />
                          <span>Cleaning...</span>
                        </>
                      ) : (
                        <>
                          <Trash2 size={14} />
                          <span>Clean</span>
                        </>
                      )}
                    </button>
                  </div>
                </div>

                {renderStatusBanner(deepPurgeSuccessMsg)}

                <div className="clean-items-scroll">
                  {deepCleanResult.categories.map((cat) => {
                    const deepKey = `deep_${cat.id}`;
                    const catProtected =
                      cat.paths && cat.paths.length > 0
                        ? cat.paths.every((p) => isPathProtected(p))
                        : !!cat.path && !cat.path.includes('(+') && isPathProtected(cat.path);
                    const isParentSelected = !catProtected && !!selectedDeepCleanCategories[cat.id];
                    const children = categoryChildren[deepKey] || [];
                    const hasSpecificChildren =
                      children.length > 0 &&
                      !isParentSelected &&
                      children.some(
                        (c) =>
                          !isPathProtected(c.path) &&
                          selectedChildPaths[childSelKey('deep_clean', c.path)]
                      );

                    return (
                      <FolderCard
                        key={cat.id}
                        itemKey={`deep_clean_${cat.id}`}
                        title={cat.name}
                        description={cat.description}
                        path={cat.path}
                        tooltip={cat.path || cat.description}
                        badges={
                          <>
                            {!cat.is_safe && (
                              <span className="clean-caution-tag">
                                <AlertTriangle size={11} />
                                <span>Caution</span>
                              </span>
                            )}
                            {catProtected && <span className="clean-ratio-badge">Protected</span>}
                          </>
                        }
                        sizeText={formatBytes(cat.size_bytes)}
                        subText={cat.file_count > 0 ? `${cat.file_count.toLocaleString()} files` : 'Clean'}
                        isSelected={isParentSelected || hasSpecificChildren}
                        isEmpty={cat.size_bytes === 0 || catProtected}
                        canExpand={cat.size_bytes > 0}
                        reserveChevronSpace={true}
                        isExpanded={!!expandedCategories[deepKey]}
                        isLoadingChildren={!!loadingChildren[deepKey]}
                        emptyChildrenText="Folder is clean or items locked by Windows System"
                        onSelect={() => {
                          if (catProtected) return;
                          toggleCategoryWithChildren(
                            'deep_clean',
                            selectedDeepCleanCategories,
                            setSelectedDeepCleanCategories,
                            cat.id,
                            deepKey,
                            cat.size_bytes
                          );
                        }}
                        onToggleExpand={() => toggleExpandCategory('deep_clean', deepKey, cat.path, cat.id)}
                        childrenItems={children}
                        isChildSelected={(child) =>
                          !isPathProtected(child.path) &&
                          (isParentSelected
                            ? !excludedChildPaths[childSelKey('deep_clean', child.path)]
                            : !!selectedChildPaths[childSelKey('deep_clean', child.path)])
                        }
                        onToggleChild={(child) => toggleChildSelection('deep_clean', isParentSelected, child)}
                        onToggleChildBatch={(batch, select) =>
                          toggleChildBatchSelection('deep_clean', isParentSelected, batch, select)
                        }
                      />
                    );
                  })}
                </div>
              </div>
            )}
          </div>
        );

      case 'space_saver':
        return (
          <div className="tool-view-container">
            {isCurrentViewScanning && spaceSaverResult === null ? (
              <div className="tool-view-content">
                <div className="tool-hero-box">
                  <div className="tool-hero-icon">
                    <Loader2 size={30} className="spin-icon" />
                  </div>
                  <h2 className="tool-hero-title">Scanning Compressible Targets</h2>
                  <p className="tool-hero-desc">
                    Locating bulky folders, uncompressed datasets, large media, and compressible files across your drive...
                  </p>
                </div>
              </div>
            ) : spaceSaverResult === null ? (
              <div className="tool-view-content">
                <div className="tool-hero-box">
                  <div className="tool-hero-icon">
                    <Archive size={30} />
                  </div>
                  <h2 className="tool-hero-title">Space Saver & Disk Reducer</h2>
                  <p className="tool-hero-desc">
                    Reclaim gigabytes of storage by compressing bulky folders, datasets, and uncompressed files into standard ZIP archives or transparent Windows NTFS LZX blocks.
                  </p>
                  {compressSuccessMsg && (
                    <div className="clean-success-banner" style={{ marginBottom: 14, borderColor: '#ef4444', color: '#fca5a5' }}>
                      <AlertTriangle size={15} />
                      <span>{compressSuccessMsg}</span>
                    </div>
                  )}
                  <button
                    type="button"
                    className="canvas-hero-btn-filled"
                    disabled={isScanning}
                    onClick={handleStartScan}
                  >
                    <Archive size={16} />
                    <span>Scan Compressible Targets</span>
                  </button>
                </div>
              </div>
            ) : (
              <div className="quick-clean-results">
                <div className="clean-results-topbar" onWheel={handleHorizontalToolbarWheel}>
                  <div className="clean-topbar-left">
                    <span className="clean-total-badge">
                      <Archive size={14} />
                      <span>{formatBytes(totalSelectedSavingsSize)} Est. Savings</span>
                    </span>
                    <span className="clean-scan-meta">
                      {spaceSaverResult.total_items} candidates • {formatBytes(spaceSaverResult.total_original_bytes)} total
                    </span>
                  </div>
                  <div className="clean-topbar-right">
                    <div className="saver-options-group">
                      <div className="saver-mode-toggle">
                        <button
                          type="button"
                          className={`saver-mode-pill ${spaceSaverMode === 'zip' ? 'active' : ''}`}
                          onClick={() => setSpaceSaverMode('zip')}
                          title="Compress items into portable standard .zip files"
                        >
                          ZIP Archive
                        </button>
                        <button
                          type="button"
                          className={`saver-mode-pill ${spaceSaverMode === 'compact' ? 'active' : ''}`}
                          onClick={() => setSpaceSaverMode('compact')}
                          title="Compress items transparently in-place using Windows NTFS LZX"
                        >
                          NTFS Compact
                        </button>
                      </div>

                      {spaceSaverMode === 'zip' && (
                        <label className="saver-checkbox-label" title="Move original files to Recycle Bin after creating .zip archive">
                          <input
                            type="checkbox"
                            checked={spaceSaverRemoveOriginal}
                            onChange={(e) => setSpaceSaverRemoveOriginal(e.target.checked)}
                          />
                          <span>Recycle original</span>
                        </label>
                      )}

                      {renderToolRescanButton(isCompressing)}

                      <button
                        type="button"
                        className="clean-purge-btn"
                        disabled={isCompressing || isScanning || selectedSpaceSaverCount === 0}
                        onClick={handleCompressSpaceSaver}
                        title={spaceSaverMode === 'zip' ? 'Create ZIP archive for selected items' : 'Compress selected items using NTFS LZX'}
                      >
                        {isCompressing ? (
                          <>
                            <Loader2 size={14} className="spin-icon" />
                            <span>Compressing...</span>
                          </>
                        ) : (
                          <>
                            <Archive size={14} />
                            <span>Compress Selected ({selectedSpaceSaverCount})</span>
                          </>
                        )}
                      </button>
                    </div>
                  </div>
                </div>

                {renderStatusBanner(compressSuccessMsg)}

                <div className="clean-items-scroll">
                  {(() => {
                    const folderItems = spaceSaverResult.items.filter((item) => item.is_dir);
                    const fileItems = spaceSaverResult.items.filter((item) => !item.is_dir);
                    const fileItemByPath = new Map(fileItems.map((f) => [f.path, f]));
                    const eligibleFiles = fileItems.filter((f) => !isPathProtected(f.path));
                    const allFilesProtected = fileItems.length > 0 && eligibleFiles.length === 0;
                    const anyFileSelected = eligibleFiles.some((f) => !!selectedSpaceSaverItems[f.id]);
                    const allFilesSelected =
                      eligibleFiles.length > 0 &&
                      eligibleFiles.every((f) => !!selectedSpaceSaverItems[f.id]);
                    const totalFileOrig = fileItems.reduce((s, f) => s + f.original_size_bytes, 0);
                    const totalFileEstSavings = fileItems.reduce(
                      (s, f) => s + f.estimated_savings_bytes,
                      0
                    );
                    const avgFileRatioPct =
                      totalFileOrig > 0
                        ? Math.round((totalFileEstSavings * 100) / totalFileOrig)
                        : 0;
                    const driveLabel = selectedPath.replace(/\\+$/, '') || selectedPath;
                    const fileChildren: CategoryChildItem[] = fileItems.map((f) => ({
                      name: f.name,
                      path: f.path,
                      is_dir: false,
                      size_bytes: f.original_size_bytes,
                      file_count: 1,
                    }));

                    return (
                      <>
                        {fileItems.length > 0 && (
                          <FolderCard
                            key="space_saver_files_stack"
                            itemKey="space_saver_files_stack"
                            title={`[${fileItems.length} Files in ${driveLabel}]`}
                            description="All individual compressible files grouped together"
                            icon={<File size={15} className="file-icon" />}
                            badges={
                              <>
                                {avgFileRatioPct > 0 && (
                                  <span className="clean-ratio-badge">-{avgFileRatioPct}% avg</span>
                                )}
                                {allFilesProtected && (
                                  <span className="clean-ratio-badge">Protected</span>
                                )}
                              </>
                            }
                            sizeText={formatBytes(totalFileOrig)}
                            subText={`Save ~${formatBytes(totalFileEstSavings)}`}
                            isSelected={anyFileSelected}
                            isEmpty={allFilesProtected}
                            canExpand={true}
                            reserveChevronSpace={true}
                            isExpanded={!!expandedCategories['space_files_stack']}
                            onSelect={() => {
                              if (eligibleFiles.length === 0) return;
                              const nextVal = !allFilesSelected;
                              setSelectedSpaceSaverItems((prev) => {
                                const next = { ...prev };
                                eligibleFiles.forEach((f) => {
                                  if (nextVal) next[f.id] = true;
                                  else delete next[f.id];
                                });
                                return next;
                              });
                            }}
                            onToggleExpand={() =>
                              setExpandedCategories((prev) => ({
                                ...prev,
                                space_files_stack: !prev.space_files_stack,
                              }))
                            }
                            childrenItems={fileChildren}
                            isChildSelected={(child) => {
                              const match = fileItemByPath.get(child.path);
                              return (
                                !!match &&
                                !isPathProtected(match.path) &&
                                !!selectedSpaceSaverItems[match.id]
                              );
                            }}
                            onToggleChild={(child) => {
                              const match = fileItemByPath.get(child.path);
                              if (match) toggleSpaceSaverItem(match.id, match.path);
                            }}
                            onDoubleClickChild={(child) => {
                              void invoke('open_in_explorer', { path: child.path });
                            }}
                          />
                        )}

                        {folderItems.map((item) => {
                          const itemProtected = isPathProtected(item.path);
                          return (
                            <FolderCard
                              key={item.id}
                              itemKey={`space_saver_${item.id}`}
                              title={item.name}
                              path={item.path}
                              icon={<Folder size={15} className="folder-icon" />}
                              badges={
                                <>
                                  <span className="clean-ratio-badge">
                                    -{item.compression_ratio_pct}%
                                  </span>
                                  {itemProtected && (
                                    <span className="clean-ratio-badge">Protected</span>
                                  )}
                                </>
                              }
                              sizeText={formatBytes(item.original_size_bytes)}
                              subText={`Save ~${formatBytes(item.estimated_savings_bytes)}`}
                              isSelected={!itemProtected && !!selectedSpaceSaverItems[item.id]}
                              isEmpty={itemProtected}
                              canExpand={item.is_dir && !!item.path}
                              reserveChevronSpace={true}
                              isExpanded={!!expandedCategories[`space_${item.id}`]}
                              isLoadingChildren={!!loadingChildren[`space_${item.id}`]}
                              emptyChildrenText="No subfolders found"
                              onSelect={() => toggleSpaceSaverItem(item.id, item.path)}
                              onToggleExpand={() =>
                                toggleExpandCategory('space_saver', `space_${item.id}`, item.path)
                              }
                              childrenItems={categoryChildren[`space_${item.id}`] || []}
                              isChildSelected={() =>
                                !itemProtected && !!selectedSpaceSaverItems[item.id]
                              }
                            />
                          );
                        })}
                      </>
                    );
                  })()}
                </div>
              </div>
            )}
          </div>
        );

      default:
        return null;
    }
  };

  return (
    <div className="fluent-app-container">
      {/* Sleek Dark Custom Header */}
      <TitleBar />

      {/* Main App Body: 3-column layout (Left Sidebar | Center Viewport | Right Sidebar) */}
      <div className="fluent-main-body">
        {/* Left Storage Sidebar: Modes & Drives Selection */}
        <StorageSidebar
          drives={drives}
          selectedPath={selectedPath}
          onSelectDrive={handleSelectDrive}
          activeMode={activeMode}
          onSelectMode={setActiveMode}
        />

        {/* Center Content Panel */}
        <div className="fluent-center-viewport">
          {activeMode === 'explorer' ? (
            <MainContentView
              rootId={summary ? summary.root_id : null}
              isScanning={isCurrentViewScanning}
              isAnyScanBusy={isScanning}
              scanError={explorerErrorMsg}
              progress={progress}
              selectedPath={selectedPath}
              driveSyncKey={driveSyncKey}
              onStartScan={handleStartScan}
              selectedCategory={selectedCategory}
              onSelectCategory={setSelectedCategory}
              activeView={activeView}
              onSelectView={setActiveView}
              settings={settings}
              onUpdateSettings={handleUpdateSettings}
            />
          ) : activeMode === 'settings' ? (
            <SettingsView
              settings={settings}
              onUpdateSettings={handleUpdateSettings}
              onResetSettings={handleResetSettings}
            />
          ) : (
            renderToolView()
          )}
        </div>

        {/* Right Sidebar: Drive Info Donut Gauge */}
        <RightSidebar
          currentDrive={currentDrive}
          totalBytesScanned={summary ? summary.total_bytes : 0}
          isScanned={isScanned}
          scanUnitFormat={settings.scanUnitFormat}
        />
      </div>
    </div>
  );
};

export default App;

