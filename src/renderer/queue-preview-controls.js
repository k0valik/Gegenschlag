/* global hL, loc, locFn, icon, ICONS, toast, ClipPreviewUI */
'use strict';

// Shared queue actions/rendering for Clip Preview batch generation and row preview state. Used by
// both the Highlight studio queue bar and the Recording director queue panel so progress, cancel
// and ready-state behavior stay identical across tabs. Pure renderer helpers; Node tests can
// require this module directly.
const QueuePreviewControls = (() => {
  function previewApi() {
    return typeof ClipPreviewUI !== 'undefined' && ClipPreviewUI ? ClipPreviewUI : null;
  }

  function available() {
    const preview = previewApi();
    return !!preview && typeof preview.generateBatch === 'function' && typeof preview.batchStatus === 'function';
  }

  function resolveItems(items) {
    if (typeof items === 'function') {
      try {
        return Array.isArray(items()) ? items() : [];
      } catch {
        return [];
      }
    }
    return Array.isArray(items) ? items : [];
  }

  function resolveJobs({ jobs, items, presetIdFor } = {}) {
    let list = [];
    if (typeof jobs === 'function') {
      try {
        list = Array.isArray(jobs()) ? jobs() : [];
      } catch {
        list = [];
      }
    } else if (Array.isArray(jobs)) {
      list = jobs;
    } else if (typeof presetIdFor === 'function') {
      list = resolveItems(items).map(item => ({ item, presetId: presetIdFor(item) }));
    }
    return list.filter(job => job && job.item && job.presetId);
  }

  function batchState() {
    if (!available()) return null;
    try {
      return ClipPreviewUI.batchStatus();
    } catch {
      return null;
    }
  }

  function previewState({ item, presetId, catalog = null } = {}) {
    const preview = previewApi();
    if (!preview || typeof preview.previewState !== 'function' || !item || !presetId) return 'none';
    try {
      return preview.previewState({ item, presetId, catalog });
    } catch {
      return 'none';
    }
  }

  function cancel() {
    const preview = previewApi();
    if (preview && typeof preview.cancelBatch === 'function') {
      try {
        preview.cancelBatch();
      } catch {}
    }
  }

  function notifyToast(message, kind) {
    if (typeof toast === 'function') toast(message, kind);
  }

  function start({ jobs = null, items = [], presetIdFor, catalog = null, onUpdate = null } = {}) {
    if (!available()) return null;
    const jobList = resolveJobs({ jobs, items, presetIdFor });
    if (!jobList.length) return null;
    let notifiedStatus = null;
    const update = snapshot => {
      if (typeof onUpdate === 'function') onUpdate(snapshot);
    };
    const pending = ClipPreviewUI.generateBatch({
      jobs: jobList,
      catalog,
      onUpdate: snapshot => {
        if (snapshot && snapshot.status !== notifiedStatus) {
          if (snapshot.status === 'done' || snapshot.status === 'failed') {
            notifiedStatus = snapshot.status;
            const ready = (snapshot.generated || 0) + (snapshot.reused || 0);
            if (snapshot.failed) {
              notifyToast(
                loc('recordingDirector.previews_done_with_errors', {
                  ready,
                  total: snapshot.total,
                  failed: snapshot.failed
                }),
                ready ? 'ok' : 'error'
              );
            } else {
              notifyToast(loc('recordingDirector.previews_done', { ready, total: snapshot.total }), 'ok');
            }
          } else if (snapshot.status === 'cancelled') {
            notifiedStatus = snapshot.status;
            notifyToast(loc('recordingDirector.previews_cancelled'), 'ok');
          }
        }
        update(snapshot);
      }
    });
    if (pending && typeof pending.catch === 'function') {
      pending.catch(error => {
        notifyToast(error && error.message ? error.message : String(error), 'error');
        update(null);
      });
    }
    return pending;
  }

  function renderActionNodes({
    jobs = null,
    items = [],
    presetIdFor,
    catalog = null,
    onUpdate = null,
    onGenerate = null,
    disabled = false,
    className = ''
  } = {}) {
    const preview = previewApi();
    if (!preview || typeof preview.generateBatch !== 'function') return [];
    const jobList = resolveJobs({ jobs, items, presetIdFor });
    const batch = batchState();
    const running = !!(batch && batch.status === 'running');
    const generate = hL(
      'button',
      {
        class: `btn queue-preview-generate${className ? ` ${className}` : ''}`,
        type: 'button',
        disabled: disabled || !jobList.length || running,
        title: loc('recordingDirector.generate_previews_title'),
        onclick: () => {
          if (typeof onGenerate === 'function') return onGenerate();
          return start({ jobs, items, presetIdFor, catalog, onUpdate });
        }
      },
      icon(ICONS.play),
      loc(running ? 'recordingDirector.generating_previews' : 'recordingDirector.generate_previews')
    );
    if (!running) return [generate];
    return [
      generate,
      hL(
        'span',
        { class: 'queue-preview-batch-status', role: 'status', 'aria-live': 'polite' },
        loc('recordingDirector.previews_progress', { done: batch.processed || 0, total: batch.total || 0 })
      ),
      hL(
        'button',
        {
          class: 'btn queue-preview-cancel',
          type: 'button',
          title: loc('recordingDirector.cancel_previews'),
          onclick: () => cancel()
        },
        icon(ICONS.x),
        loc('recordingDirector.cancel_previews')
      )
    ];
  }

  function renderPreviewButton({ item, presetId, catalog = null, className = '', iconSvg = '', ariaLabel = null, onClick } = {}) {
    const ready = previewState({ item, presetId, catalog }) === 'ready';
    const title = loc(ready ? 'recordingDirector.preview_cached_title' : 'recordingDirector.preview_title');
    let aria = title;
    if (typeof ariaLabel === 'function') {
      const build = () => ariaLabel(ready, title);
      aria = typeof locFn === 'function' ? locFn(build) : build();
    } else if (typeof ariaLabel === 'string' && ariaLabel) {
      aria = ariaLabel;
    }
    const children = [icon(iconSvg || ICONS.play), loc('recordingDirector.preview')];
    if (ready) children.push(hL('span', { class: 'queue-preview-ready', title, 'aria-hidden': 'true' }));
    return hL(
      'button',
      {
        class: `btn queue-preview-button${className ? ` ${className}` : ''}${ready ? ' is-ready' : ''}`,
        type: 'button',
        title,
        'aria-label': aria,
        onclick: onClick
      },
      ...children
    );
  }

  return {
    available,
    batchState,
    previewState,
    start,
    cancel,
    renderActionNodes,
    renderPreviewButton
  };
})();
if (typeof module !== 'undefined' && module.exports) module.exports = QueuePreviewControls;
