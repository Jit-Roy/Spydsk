import React, { useState, useEffect } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { Minus, Square, Copy, X } from 'lucide-react';
import appLogo from '../assets/logo.svg';

export const TitleBar: React.FC = () => {
  const [isMaximized, setIsMaximized] = useState(false);
  const [isDraggable, setIsDraggable] = useState(true);

  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    const initTitleBar = async () => {
      try {
        const persisted = await invoke<{ draggable: boolean; maximized: boolean }>(
          'get_window_state_info'
        );
        if (disposed) return;
        setIsDraggable(persisted.draggable);
        setIsMaximized(persisted.maximized);
      } catch {
        // Fallback to live window check below
      }
      try {
        const appWindow = getCurrentWindow();
        const currentMax = await appWindow.isMaximized();
        if (disposed) return;
        setIsMaximized(currentMax);
        const fn = await appWindow.onResized(async () => {
          if (!disposed) {
            setIsMaximized(await appWindow.isMaximized());
          }
        });
        if (disposed) {
          fn();
        } else {
          unlisten = fn;
        }
      } catch (err) {
        console.error('Failed to listen to window resize:', err);
      }
    };
    initTitleBar();
    return () => {
      disposed = true;
      if (unlisten) unlisten();
    };
  }, []);

  const handleMinimize = async (e: React.MouseEvent) => {
    e.stopPropagation();
    try {
      await invoke('window_minimize');
    } catch (err) {
      console.error('Minimize failed:', err);
    }
  };

  const handleMaximize = async (e: React.MouseEvent) => {
    e.stopPropagation();
    try {
      await invoke('window_maximize');
      const appWindow = getCurrentWindow();
      window.setTimeout(() => {
        appWindow.isMaximized().then(setIsMaximized).catch(() => {});
      }, 45);
    } catch (err) {
      console.error('Maximize failed:', err);
    }
  };

  const handleClose = async (e: React.MouseEvent) => {
    e.stopPropagation();
    try {
      await invoke('window_close');
    } catch (err) {
      console.error('Close failed:', err);
    }
  };

  const dragAttr = isDraggable ? '' : 'false';

  return (
    <header className="custom-titlebar" data-tauri-drag-region={dragAttr}>
      {/* Draggable Area with App Logo */}
      <div className="titlebar-left" data-tauri-drag-region={dragAttr}>
        <img
          src={appLogo}
          alt="Spydsk"
          className="titlebar-app-icon"
          data-tauri-drag-region={dragAttr}
        />
      </div>

      {/* Right Controls: Native Window Controls (Min, Max, Close) */}
      <div className="titlebar-right" data-tauri-drag-region="false">
        <button
          type="button"
          className="win-ctrl-btn"
          onClick={handleMinimize}
          title="Minimize"
          data-tauri-drag-region="false"
        >
          <Minus size={14} strokeWidth={1.5} />
        </button>
        <button
          type="button"
          className="win-ctrl-btn"
          onClick={handleMaximize}
          title={isMaximized ? "Restore Down" : "Maximize"}
          data-tauri-drag-region="false"
        >
          {isMaximized ? (
            <Copy size={11} strokeWidth={1.5} />
          ) : (
            <Square size={12} strokeWidth={1.5} />
          )}
        </button>
        <button
          type="button"
          className="win-ctrl-btn win-close-btn"
          onClick={handleClose}
          title="Close"
          data-tauri-drag-region="false"
        >
          <X size={14} strokeWidth={1.5} />
        </button>
      </div>
    </header>
  );
};

