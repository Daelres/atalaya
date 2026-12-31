(function () {
  'use strict';

  const { invoke, Channel } = window.__TAURI__.core;
  const Lib = globalThis.AtalayaLib;

  const state = {
    spaces: [],
    selectedSpaceName: null,
    selectedTabId: null,
    activeView: 'terminal',
    activeViewer: null,
    attachedTabId: null,
    attachGeneration: 0,
    sendChain: Promise.resolve(),
    diffData: null,
    selectedDiffFile: null,
    prData: null,
    pollTimer: null,
    pollInFlight: false,
    lastTreeKey: ''
  };

  const el = {
    sidebarTree: document.getElementById('sidebar-tree'),
    selectedSpaceLabel: document.getElementById('selected-space-label'),
    selectedTabLabel: document.getElementById('selected-tab-label'),
    viewTabs: Array.from(document.querySelectorAll('.view-tab')),
    panelTerminal: document.getElementById('panel-terminal'),
    panelChanges: document.getElementById('panel-changes'),
    panelPr: document.getElementById('panel-pr'),
    terminalEmpty: document.getElementById('terminal-empty'),
    terminalHost: document.getElementById('terminal-host'),
    btnNewSpace: document.getElementById('btn-new-space'),
    btnCleanup: document.getElementById('btn-cleanup'),
    btnSettings: document.getElementById('btn-settings'),
    btnNewTab: document.getElementById('btn-new-tab'),
    btnRenameTab: document.getElementById('btn-rename-tab'),
    btnStartTab: document.getElementById('btn-start-tab'),
    btnCloseTab: document.getElementById('btn-close-tab'),
    btnRefreshDiff: document.getElementById('btn-refresh-diff'),
    diffTruncatedBanner: document.getElementById('diff-truncated-banner'),
    changesEmpty: document.getElementById('changes-empty'),
    changesLayout: document.getElementById('changes-layout'),
    diffFileList: document.getElementById('diff-file-list'),
    diffViewer: document.getElementById('diff-viewer'),
    btnRefreshPr: document.getElementById('btn-refresh-pr'),
    prContent: document.getElementById('pr-content'),
    statusBar: document.querySelector('.status-bar'),
    statusMessage: document.getElementById('status-message')
  };

  function setStatus(message, isError) {
    el.statusMessage.textContent = message;
    el.statusBar.dataset.error = isError ? 'true' : 'false';
  }

  function errorMessage(err) {
    if (err && typeof err === 'object' && typeof err.message === 'string') {
      return err.message;
    }
    return String(err);
  }

  async function api(method, params) {
    const request = params === undefined ? { method } : { method, params };
    return invoke('api', { request });
  }

  function getSelectedSpace() {
    return state.spaces.find((s) => s.name === state.selectedSpaceName) || null;
  }

  function getSelectedTab() {
    const space = getSelectedSpace();
    if (!space || !Array.isArray(space.tabs)) {
      return null;
    }
    return space.tabs.find((t) => t.id === state.selectedTabId) || null;
  }

  function readCssVar(name, fallback) {
    const value = getComputedStyle(document.documentElement).getPropertyValue(name).trim();
    return value || fallback;
  }

  function getTerminalTheme() {
    const dark = window.matchMedia('(prefers-color-scheme: dark)').matches;
    return {
      background: readCssVar('--term-bg', dark ? '#0d1117' : '#ffffff'),
      foreground: readCssVar('--term-fg', dark ? '#e6edf3' : '#1f2328'),
      cursor: readCssVar('--accent', dark ? '#2f81f7' : '#0969da')
    };
  }

  const term = new Terminal({
    cursorBlink: true,
    scrollback: 5000,
    theme: getTerminalTheme()
  });
  const fitAddon = new FitAddon.FitAddon();
  term.loadAddon(fitAddon);
  term.open(el.terminalHost);

  const colorSchemeMedia = window.matchMedia('(prefers-color-scheme: dark)');
  colorSchemeMedia.addEventListener('change', () => {
    term.options.theme = getTerminalTheme();
  });

  function enqueueSend(bytes) {
    const targetTabId = state.attachedTabId;
    if (targetTabId === null || bytes.length === 0) {
      return;
    }
    const chunks = Lib.chunkBytes(bytes, Lib.MAX_CHUNK_BYTES);
    for (const chunk of chunks) {
      const encoded = Lib.bytesToBase64(chunk);
      state.sendChain = state.sendChain
        .then(() => {
          if (state.attachedTabId !== targetTabId) {
            return null;
          }
          return api('tab_send', { tab: targetTabId, data: encoded });
        })
        .catch((err) => {
          setStatus(errorMessage(err), true);
        });
    }
  }

  term.onData((data) => {
    enqueueSend(Lib.utf8ToBytes(data));
  });

  term.onBinary((data) => {
    const bytes = new Uint8Array(data.length);
    for (let i = 0; i < data.length; i += 1) {
      bytes[i] = data.charCodeAt(i) & 0xff;
    }
    enqueueSend(bytes);
  });

  let resizeTimer = null;
  function scheduleTerminalFit() {
    if (resizeTimer !== null) {
      clearTimeout(resizeTimer);
    }
    resizeTimer = setTimeout(() => {
      resizeTimer = null;
      if (el.terminalHost.hidden || state.activeView !== 'terminal') {
        return;
      }
      fitAddon.fit();
      if (state.attachedTabId !== null && term.rows > 0 && term.cols > 0) {
        api('tab_resize', {
          tab: state.attachedTabId,
          size: { rows: term.rows, cols: term.cols }
        }).catch((err) => setStatus(errorMessage(err), true));
      }
    }, 80);
  }

  const resizeObserver = new ResizeObserver(() => {
    scheduleTerminalFit();
  });
  resizeObserver.observe(el.terminalHost);

  async function detachCurrentViewer() {
    const viewer = state.activeViewer;
    state.activeViewer = null;
    state.attachedTabId = null;
    if (viewer !== null) {
      try {
        await invoke('detach', { viewer });
      } catch (err) {
        setStatus(errorMessage(err), true);
      }
    }
  }

  async function attachTab(tabId) {
    state.attachGeneration += 1;
    const myGen = state.attachGeneration;

    await detachCurrentViewer();
    if (myGen !== state.attachGeneration) {
      return;
    }

    term.reset();
    if (tabId === null) {
      el.terminalHost.hidden = true;
      el.terminalEmpty.hidden = false;
      return;
    }

    el.terminalEmpty.hidden = true;
    el.terminalHost.hidden = false;
    fitAddon.fit();
    term.focus();

    const ch = new Channel();
    ch.onmessage = (ev) => {
      if (myGen !== state.attachGeneration || !ev || typeof ev !== 'object') {
        return;
      }
      if (ev.event === 'snapshot') {
        term.reset();
        if (typeof ev.data === 'string' && ev.data.length > 0) {
          term.write(Lib.base64ToBytes(ev.data));
        }
      } else if (ev.event === 'output') {
        if (typeof ev.data === 'string' && ev.data.length > 0) {
          term.write(Lib.base64ToBytes(ev.data));
        }
      } else if (ev.event === 'exit') {
        setStatus('Tab exited with code ' + String(ev.code), false);
        pollSpacesOnce();
      }
    };

    try {
      const viewer = await invoke('attach', { tab: tabId, onEvent: ch });
      if (myGen !== state.attachGeneration) {
        await invoke('detach', { viewer });
        return;
      }
      state.activeViewer = viewer;
      state.attachedTabId = tabId;
      scheduleTerminalFit();
    } catch (err) {
      if (myGen === state.attachGeneration) {
        setStatus(errorMessage(err), true);
      }
    }
  }

  function buildStateBadge(tabState) {
    const meta = Lib.stateMeta(tabState);
    const badge = document.createElement('span');
    badge.className = 'state-badge';

    const dot = document.createElement('span');
    dot.className = 'state-dot';
    dot.dataset.tone = meta.tone;
    dot.setAttribute('aria-hidden', 'true');

    const text = document.createElement('span');
    text.textContent = meta.label;

    badge.append(dot, text);
    return badge;
  }

  function computeTreeKey(spaces) {
    return JSON.stringify({
      selectedSpaceName: state.selectedSpaceName,
      selectedTabId: state.selectedTabId,
      spaces: spaces.map((s) => ({
        id: s.id,
        repo: s.repo,
        name: s.name,
        branch: s.branch,
        tabs: (s.tabs || []).map((t) => ({
          id: t.id,
          name: t.name,
          agent: t.agent,
          running: t.running,
          state: t.state
        }))
      }))
    });
  }

  function captureSidebarFocus() {
    const active = document.activeElement;
    if (!active || !el.sidebarTree.contains(active)) {
      return null;
    }
    if (active.dataset.focusKey) {
      return active.dataset.focusKey;
    }
    return null;
  }

  function restoreSidebarFocus(focusKey) {
    if (!focusKey) {
      return;
    }
    const candidates = el.sidebarTree.querySelectorAll('[data-focus-key]');
    for (const node of candidates) {
      if (node.dataset.focusKey === focusKey) {
        node.focus();
        break;
      }
    }
  }

  function renderSidebar() {
    const key = computeTreeKey(state.spaces);
    if (key === state.lastTreeKey) {
      return;
    }
    state.lastTreeKey = key;

    const focusKey = captureSidebarFocus();
    const groups = Lib.groupSpacesByRepo(state.spaces);
    const frag = document.createDocumentFragment();

    if (groups.length === 0) {
      const empty = document.createElement('p');
      empty.className = 'empty-state';
      empty.textContent = 'No spaces yet. Click New Space to get started.';
      frag.append(empty);
    } else {
      for (const group of groups) {
        const repoSection = document.createElement('section');
        repoSection.className = 'repo-group';

        const repoHeader = document.createElement('div');
        repoHeader.className = 'repo-header';

        const repoName = document.createElement('span');
        repoName.textContent = group.repo;

        const removeRepoBtn = document.createElement('button');
        removeRepoBtn.type = 'button';
        removeRepoBtn.className = 'btn btn-sm';
        removeRepoBtn.textContent = 'Remove';
        removeRepoBtn.setAttribute('aria-label', 'Remove repository ' + group.repo);
        removeRepoBtn.dataset.focusKey = 'remove-repo:' + group.repo;
        removeRepoBtn.addEventListener('click', () => confirmRemoveRepo(group.repo));

        repoHeader.append(repoName, removeRepoBtn);
        repoSection.append(repoHeader);

        for (const space of group.spaces) {
          const card = document.createElement('div');
          card.className = 'space-card';
          card.dataset.selected = space.name === state.selectedSpaceName ? 'true' : 'false';

          const spaceRow = document.createElement('div');
          spaceRow.className = 'space-row';

          const selectSpaceBtn = document.createElement('button');
          selectSpaceBtn.type = 'button';
          selectSpaceBtn.className = 'space-select-btn';
          selectSpaceBtn.textContent = space.name || space.branch;
          selectSpaceBtn.dataset.focusKey = 'space:' + space.name;
          selectSpaceBtn.addEventListener('click', () => selectSpace(space.name));

          const removeSpaceBtn = document.createElement('button');
          removeSpaceBtn.type = 'button';
          removeSpaceBtn.className = 'btn btn-sm';
          removeSpaceBtn.textContent = 'Remove';
          removeSpaceBtn.setAttribute('aria-label', 'Remove space ' + space.name);
          removeSpaceBtn.dataset.focusKey = 'remove-space:' + space.name;
          removeSpaceBtn.addEventListener('click', () => confirmRemoveSpace(space.name));

          spaceRow.append(selectSpaceBtn, removeSpaceBtn);
          card.append(spaceRow);

          const tabList = document.createElement('ul');
          tabList.className = 'tab-list';
          for (const tab of space.tabs || []) {
            const li = document.createElement('li');
            const tabBtn = document.createElement('button');
            tabBtn.type = 'button';
            tabBtn.className = 'tab-item-btn';
            tabBtn.setAttribute('role', 'treeitem');
            tabBtn.setAttribute('aria-selected', tab.id === state.selectedTabId ? 'true' : 'false');
            tabBtn.dataset.focusKey = 'tab:' + String(tab.id);
            tabBtn.addEventListener('click', () => selectTab(space.name, tab.id));

            const nameWrap = document.createElement('span');
            nameWrap.className = 'tab-name-wrap';

            const nameText = document.createElement('span');
            nameText.className = 'tab-name-text';
            const kindSuffix = tab.agent ? ' [' + tab.agent + ']' : '';
            nameText.textContent = (tab.name || 'tab') + kindSuffix;

            nameWrap.append(nameText);
            tabBtn.append(nameWrap, buildStateBadge(tab.state));
            li.append(tabBtn);
            tabList.append(li);
          }

          card.append(tabList);
          repoSection.append(card);
        }

        frag.append(repoSection);
      }
    }

    el.sidebarTree.replaceChildren(frag);
    restoreSidebarFocus(focusKey);
  }

  function updateHeader() {
    const space = getSelectedSpace();
    const tab = getSelectedTab();

    if (!space) {
      el.selectedSpaceLabel.textContent = 'No space selected';
      el.selectedTabLabel.replaceChildren();
    } else {
      const basePart = space.base ? ' (base: ' + space.base + ')' : '';
      el.selectedSpaceLabel.textContent = space.name + ' — ' + space.branch + basePart;
      if (tab) {
        const prefix = document.createElement('span');
        prefix.textContent = (tab.name || 'tab') + (tab.agent ? ' (' + tab.agent + ')' : ' (shell)');
        el.selectedTabLabel.replaceChildren(prefix, buildStateBadge(tab.state));
      } else {
        el.selectedTabLabel.textContent = 'No tab selected';
      }
    }

    el.btnNewTab.disabled = !space;
    el.btnRenameTab.disabled = !tab;
    el.btnStartTab.disabled = !tab || Boolean(tab.running);
    el.btnCloseTab.disabled = !tab;
  }

  function setView(viewName) {
    state.activeView = viewName;
    for (const btn of el.viewTabs) {
      btn.setAttribute('aria-selected', btn.dataset.view === viewName ? 'true' : 'false');
    }
    el.panelTerminal.hidden = viewName !== 'terminal';
    el.panelChanges.hidden = viewName !== 'changes';
    el.panelPr.hidden = viewName !== 'pr';

    if (viewName === 'terminal') {
      scheduleTerminalFit();
    } else if (viewName === 'changes') {
      loadDiff();
    } else if (viewName === 'pr') {
      loadPr();
    }
  }

  function clearSpaceViews() {
    el.diffFileList.replaceChildren();
    el.diffViewer.replaceChildren();
    el.diffTruncatedBanner.hidden = true;
    el.prContent.replaceChildren();
  }

  function selectSpace(spaceName) {
    if (state.selectedSpaceName !== spaceName) {
      state.selectedSpaceName = spaceName;
      state.diffData = null;
      state.selectedDiffFile = null;
      state.prData = null;
      clearSpaceViews();
      const space = getSelectedSpace();
      const firstTab = space && Array.isArray(space.tabs) && space.tabs.length > 0 ? space.tabs[0] : null;
      const nextTabId = firstTab ? firstTab.id : null;
      state.selectedTabId = nextTabId;
      attachTab(nextTabId);
    }
    renderSidebar();
    updateHeader();
    if (state.activeView === 'changes') {
      loadDiff();
    } else if (state.activeView === 'pr') {
      loadPr();
    }
  }

  function selectTab(spaceName, tabId) {
    const spaceChanged = state.selectedSpaceName !== spaceName;
    state.selectedSpaceName = spaceName;
    if (spaceChanged) {
      state.diffData = null;
      state.selectedDiffFile = null;
      state.prData = null;
      clearSpaceViews();
    }
    if (state.selectedTabId !== tabId) {
      state.selectedTabId = tabId;
      attachTab(tabId);
    }
    if (state.activeView !== 'terminal') {
      setView('terminal');
    }
    renderSidebar();
    updateHeader();
  }

  async function pollSpacesOnce() {
    if (state.pollInFlight) {
      return;
    }
    state.pollInFlight = true;
    try {
      const spaces = await api('space_list');
      state.spaces = Array.isArray(spaces) ? spaces : [];

      if (state.selectedSpaceName && !getSelectedSpace()) {
        state.selectedSpaceName = null;
        state.selectedTabId = null;
        attachTab(null);
      }
      if (!state.selectedSpaceName && state.spaces.length > 0) {
        state.selectedSpaceName = state.spaces[0].name;
      }
      const space = getSelectedSpace();
      if (space && state.selectedTabId !== null && !getSelectedTab()) {
        state.selectedTabId = null;
        attachTab(null);
      }
      if (space && state.selectedTabId === null && Array.isArray(space.tabs) && space.tabs.length > 0) {
        state.selectedTabId = space.tabs[0].id;
        attachTab(state.selectedTabId);
      }

      renderSidebar();
      updateHeader();
    } catch (err) {
      setStatus(errorMessage(err), true);
    } finally {
      state.pollInFlight = false;
    }
  }

  function schedulePoll() {
    if (state.pollTimer !== null) {
      clearTimeout(state.pollTimer);
    }
    state.pollTimer = setTimeout(async () => {
      await pollSpacesOnce();
      schedulePoll();
    }, 1000);
  }

  // --- Changes view ---

  async function loadDiff() {
    const space = getSelectedSpace();
    if (!space) {
      el.changesEmpty.hidden = false;
      el.changesLayout.hidden = true;
      el.diffTruncatedBanner.hidden = true;
      return;
    }
    try {
      const diff = await api('space_diff', { space: space.name });
      // The selection may have changed while git was working.
      if (space.name !== state.selectedSpaceName) {
        return;
      }
      state.diffData = diff;
      el.changesEmpty.hidden = true;
      el.changesLayout.hidden = false;
      el.diffTruncatedBanner.hidden = !diff.truncated;

      const files = Array.isArray(diff.files) ? diff.files : [];
      if (files.length === 0) {
        state.selectedDiffFile = null;
        el.diffFileList.replaceChildren();
        const none = document.createElement('p');
        none.className = 'empty-state';
        none.textContent = 'No changes since this space left its base.';
        el.diffViewer.replaceChildren(none);
        return;
      }
      if (!state.selectedDiffFile || !files.some((f) => f.path === state.selectedDiffFile)) {
        state.selectedDiffFile = files[0].path;
      }
      renderDiffFileList(files);
      renderSelectedDiffFile(files);
    } catch (err) {
      setStatus(errorMessage(err), true);
    }
  }

  function renderDiffFileList(files) {
    const frag = document.createDocumentFragment();
    for (const file of files) {
      const li = document.createElement('li');
      const btn = document.createElement('button');
      btn.type = 'button';
      btn.className = 'diff-file-btn';
      btn.textContent = file.binary ? file.path + ' (binary)' : file.path;
      btn.setAttribute('aria-selected', file.path === state.selectedDiffFile ? 'true' : 'false');
      btn.addEventListener('click', () => {
        state.selectedDiffFile = file.path;
        renderDiffFileList(files);
        renderSelectedDiffFile(files);
      });
      li.append(btn);
      frag.append(li);
    }
    el.diffFileList.replaceChildren(frag);
  }

  function renderSelectedDiffFile(files) {
    const file = files.find((f) => f.path === state.selectedDiffFile);
    if (!file) {
      el.diffViewer.replaceChildren();
      return;
    }
    if (file.binary) {
      const msg = document.createElement('p');
      msg.className = 'empty-state';
      msg.textContent = 'Binary file: ' + file.path + ' (diff not shown).';
      el.diffViewer.replaceChildren(msg);
      return;
    }

    const table = document.createElement('table');
    table.className = 'diff-table';
    const tbody = document.createElement('tbody');

    for (const line of file.lines || []) {
      const tr = document.createElement('tr');
      tr.className = 'diff-line-row';
      tr.dataset.kind = line.kind || 'context';

      const target = Lib.diffLineCommentTarget(file.path, line);
      if (target) {
        tr.dataset.commentable = 'true';
        tr.tabIndex = 0;
        tr.setAttribute('role', 'button');
        tr.setAttribute('aria-label', 'Comment on ' + target.file + ' line ' + String(target.line));
        tr.addEventListener('click', () => openCommentDialog(target));
        tr.addEventListener('keydown', (ev) => {
          if (ev.key === 'Enter' || ev.key === ' ') {
            ev.preventDefault();
            openCommentDialog(target);
          }
        });
      }

      const tdOld = document.createElement('td');
      tdOld.className = 'diff-num';
      tdOld.textContent = line.old != null ? String(line.old) : '';

      const tdNew = document.createElement('td');
      tdNew.className = 'diff-num';
      tdNew.textContent = line.new != null ? String(line.new) : '';

      const tdText = document.createElement('td');
      tdText.className = 'diff-text';
      tdText.textContent = line.text || '';

      tr.append(tdOld, tdNew, tdText);
      tbody.append(tr);
    }

    table.append(tbody);
    el.diffViewer.replaceChildren(table);
  }

  // --- PR view ---

  async function loadPr() {
    const space = getSelectedSpace();
    if (!space) {
      const p = document.createElement('p');
      p.className = 'empty-state';
      p.textContent = 'Select a space to view its pull request.';
      el.prContent.replaceChildren(p);
      return;
    }
    try {
      const pr = await api('space_pr', { space: space.name });
      if (space.name !== state.selectedSpaceName) {
        return;
      }
      state.prData = pr;
      if (!pr) {
        const p = document.createElement('p');
        p.className = 'empty-state';
        p.textContent = 'No pull request found for this space.';
        el.prContent.replaceChildren(p);
        return;
      }

      const card = document.createElement('div');
      card.className = 'pr-card';

      const heading = document.createElement('h2');
      heading.className = 'modal-title';
      heading.textContent = '#' + String(pr.number) + ' ' + (pr.title || '');

      const stateRow = document.createElement('div');
      stateRow.textContent = 'State: ' + (pr.state || 'unknown') + ' | Base: ' + (pr.base || '');

      const headRow = document.createElement('div');
      headRow.textContent = 'Head OID: ' + (pr.head_oid || '');

      const urlRow = document.createElement('div');
      const urlLabel = document.createElement('span');
      urlLabel.textContent = 'URL: ';
      const urlText = document.createElement('code');
      urlText.className = 'selectable-url';
      urlText.textContent = pr.url || '';
      urlRow.append(urlLabel, urlText);

      const checks = pr.checks || {};
      const checksRow = document.createElement('div');
      checksRow.textContent =
        'Checks — Passed: ' +
        String(checks.passed ?? 0) +
        ', Failed: ' +
        String(checks.failed ?? 0) +
        ', Pending: ' +
        String(checks.pending ?? 0);

      card.append(heading, stateRow, headRow, urlRow, checksRow);
      el.prContent.replaceChildren(card);
    } catch (err) {
      setStatus(errorMessage(err), true);
    }
  }

  // --- Dialogs ---

  const commentDialog = document.getElementById('comment-dialog');
  const commentForm = document.getElementById('comment-form');
  const commentTargetLabel = document.getElementById('comment-target-label');
  const commentAgentSelect = document.getElementById('comment-agent-select');
  const commentNoAgent = document.getElementById('comment-no-agent');
  const commentText = document.getElementById('comment-text');
  const commentError = document.getElementById('comment-error');
  const btnCommentSubmit = document.getElementById('btn-comment-submit');
  let activeCommentTarget = null;

  function openCommentDialog(target) {
    const space = getSelectedSpace();
    if (!space) {
      return;
    }
    activeCommentTarget = target;
    commentTargetLabel.textContent = target.file + ':' + String(target.line);
    commentText.value = '';
    commentError.hidden = true;

    const agentTabs = (space.tabs || []).filter((t) => t.agent !== null);
    commentAgentSelect.replaceChildren();
    if (agentTabs.length === 0) {
      commentNoAgent.hidden = false;
      commentAgentSelect.disabled = true;
      btnCommentSubmit.disabled = true;
    } else {
      commentNoAgent.hidden = true;
      commentAgentSelect.disabled = false;
      btnCommentSubmit.disabled = false;
      for (const tab of agentTabs) {
        const opt = document.createElement('option');
        opt.value = String(tab.id);
        opt.textContent = (tab.name || 'tab') + ' (' + tab.agent + ')';
        commentAgentSelect.append(opt);
      }
    }
    commentDialog.showModal();
  }

  document.getElementById('btn-comment-cancel').addEventListener('click', () => {
    commentDialog.close();
  });

  commentForm.addEventListener('submit', async (ev) => {
    ev.preventDefault();
    if (!activeCommentTarget) {
      return;
    }
    const tabId = Number(commentAgentSelect.value);
    if (!Number.isInteger(tabId)) {
      return;
    }
    try {
      await api('tab_comment', {
        tab: tabId,
        file: activeCommentTarget.file,
        line: activeCommentTarget.line,
        comment: commentText.value
      });
      commentDialog.close();
      setStatus('Comment sent to agent tab.', false);
    } catch (err) {
      commentError.textContent = errorMessage(err);
      commentError.hidden = false;
    }
  });

  // Creation wizard
  const wizardDialog = document.getElementById('create-space-dialog');
  const wizardForm = document.getElementById('create-space-form');
  const wizardStepEls = [
    document.getElementById('wizard-step-1'),
    document.getElementById('wizard-step-2'),
    document.getElementById('wizard-step-3'),
    document.getElementById('wizard-step-notes')
  ];
  const wizardRepoSelect = document.getElementById('wizard-repo-select');
  const wizardRepoPath = document.getElementById('wizard-repo-path');
  const wizardRepoName = document.getElementById('wizard-repo-name');
  const wizardBranch = document.getElementById('wizard-branch');
  const wizardBase = document.getElementById('wizard-base');
  const wizardFirstTab = document.getElementById('wizard-first-tab');
  const wizardNotesList = document.getElementById('wizard-notes-list');
  const wizardError = document.getElementById('wizard-error');
  const btnWizardBack = document.getElementById('btn-wizard-back');
  const btnWizardNext = document.getElementById('btn-wizard-next');
  const btnWizardCreate = document.getElementById('btn-wizard-create');
  const btnWizardDone = document.getElementById('btn-wizard-done');
  const btnWizardCancel = document.getElementById('btn-wizard-cancel');
  let wizardStep = 1;

  function setWizardStep(step) {
    wizardStep = step;
    wizardError.hidden = true;
    wizardStepEls.forEach((node, idx) => {
      node.hidden = idx + 1 !== step;
    });
    btnWizardCancel.hidden = step === 4;
    btnWizardBack.hidden = step <= 1 || step === 4;
    btnWizardNext.hidden = step >= 3;
    btnWizardCreate.hidden = step !== 3;
    btnWizardDone.hidden = step !== 4;
  }

  async function refreshWizardRepos(selectName) {
    const repos = await api('repo_list');
    wizardRepoSelect.replaceChildren();
    for (const repo of Array.isArray(repos) ? repos : []) {
      const opt = document.createElement('option');
      opt.value = repo.name;
      opt.textContent = repo.name + ' (' + repo.path + ')';
      wizardRepoSelect.append(opt);
    }
    if (selectName) {
      wizardRepoSelect.value = selectName;
    }
  }

  el.btnNewSpace.addEventListener('click', async () => {
    wizardRepoPath.value = '';
    wizardRepoName.value = '';
    wizardBranch.value = '';
    wizardBase.value = '';
    wizardFirstTab.value = 'shell';
    setWizardStep(1);
    try {
      await refreshWizardRepos();
      wizardDialog.showModal();
    } catch (err) {
      setStatus(errorMessage(err), true);
    }
  });

  document.getElementById('btn-wizard-add-repo').addEventListener('click', async () => {
    const path = wizardRepoPath.value.trim();
    if (!path) {
      wizardError.textContent = 'Repository path is required.';
      wizardError.hidden = false;
      return;
    }
    const name = wizardRepoName.value.trim() || null;
    try {
      const added = await api('repo_add', { path, name });
      await refreshWizardRepos(added && added.name ? added.name : undefined);
      wizardRepoPath.value = '';
      wizardRepoName.value = '';
      wizardError.hidden = true;
    } catch (err) {
      wizardError.textContent = errorMessage(err);
      wizardError.hidden = false;
    }
  });

  btnWizardBack.addEventListener('click', () => {
    if (wizardStep > 1 && wizardStep <= 3) {
      setWizardStep(wizardStep - 1);
    }
  });

  btnWizardNext.addEventListener('click', () => {
    if (wizardStep === 1) {
      if (!wizardRepoSelect.value) {
        wizardError.textContent = 'Select or add a repository first.';
        wizardError.hidden = false;
        return;
      }
      setWizardStep(2);
      wizardBranch.focus();
    } else if (wizardStep === 2) {
      if (!wizardBranch.value.trim()) {
        wizardError.textContent = 'Branch name is required.';
        wizardError.hidden = false;
        return;
      }
      setWizardStep(3);
    }
  });

  btnWizardCancel.addEventListener('click', () => wizardDialog.close());
  btnWizardDone.addEventListener('click', () => wizardDialog.close());

  wizardForm.addEventListener('submit', async (ev) => {
    ev.preventDefault();
    // Enter submits the form from any step: it must not skip ahead or create twice.
    if (wizardStep < 3) {
      btnWizardNext.click();
      return;
    }
    if (wizardStep > 3) {
      wizardDialog.close();
      return;
    }
    const repo = wizardRepoSelect.value;
    const branch = wizardBranch.value.trim();
    const base = wizardBase.value.trim() || null;
    const firstTab = wizardFirstTab.value;

    try {
      const created = await api('space_create', { repo, branch, base });
      let createdTab = null;
      if (firstTab !== 'none') {
        const agent = firstTab === 'shell' ? null : firstTab;
        const cols = term.cols > 0 ? term.cols : 80;
        const rows = term.rows > 0 ? term.rows : 24;
        createdTab = await api('tab_new', {
          space: created.name,
          name: null,
          agent,
          size: { rows, cols }
        });
      }

      await pollSpacesOnce();
      if (created && created.name) {
        selectSpace(created.name);
        if (createdTab && createdTab.id) {
          selectTab(created.name, createdTab.id);
        }
      }

      const notes = Array.isArray(created && created.notes) ? created.notes : [];
      if (notes.length > 0) {
        wizardNotesList.replaceChildren();
        for (const note of notes) {
          const li = document.createElement('li');
          li.textContent = note;
          wizardNotesList.append(li);
        }
        setWizardStep(4);
      } else {
        wizardDialog.close();
      }
      setStatus('Created space ' + created.name, false);
    } catch (err) {
      wizardError.textContent = errorMessage(err);
      wizardError.hidden = false;
    }
  });

  // New tab dialog
  const newTabDialog = document.getElementById('new-tab-dialog');
  const newTabForm = document.getElementById('new-tab-form');
  const newTabName = document.getElementById('new-tab-name');
  const newTabKind = document.getElementById('new-tab-kind');
  const newTabError = document.getElementById('new-tab-error');

  el.btnNewTab.addEventListener('click', () => {
    newTabName.value = '';
    newTabKind.value = 'shell';
    newTabError.hidden = true;
    newTabDialog.showModal();
  });

  document.getElementById('btn-new-tab-cancel').addEventListener('click', () => {
    newTabDialog.close();
  });

  newTabForm.addEventListener('submit', async (ev) => {
    ev.preventDefault();
    const space = getSelectedSpace();
    if (!space) {
      return;
    }
    const name = newTabName.value.trim() || null;
    const agent = newTabKind.value === 'shell' ? null : newTabKind.value;
    const cols = term.cols > 0 ? term.cols : 80;
    const rows = term.rows > 0 ? term.rows : 24;
    try {
      const tab = await api('tab_new', {
        space: space.name,
        name,
        agent,
        size: { rows, cols }
      });
      newTabDialog.close();
      await pollSpacesOnce();
      if (tab && tab.id) {
        selectTab(space.name, tab.id);
      }
    } catch (err) {
      newTabError.textContent = errorMessage(err);
      newTabError.hidden = false;
    }
  });

  // Rename tab dialog
  const renameTabDialog = document.getElementById('rename-tab-dialog');
  const renameTabForm = document.getElementById('rename-tab-form');
  const renameTabInput = document.getElementById('rename-tab-input');
  const renameTabError = document.getElementById('rename-tab-error');

  el.btnRenameTab.addEventListener('click', () => {
    const tab = getSelectedTab();
    if (!tab) {
      return;
    }
    renameTabInput.value = tab.name || '';
    renameTabError.hidden = true;
    renameTabDialog.showModal();
  });

  document.getElementById('btn-rename-cancel').addEventListener('click', () => {
    renameTabDialog.close();
  });

  renameTabForm.addEventListener('submit', async (ev) => {
    ev.preventDefault();
    const tab = getSelectedTab();
    if (!tab) {
      return;
    }
    const name = renameTabInput.value.trim();
    if (!name) {
      renameTabError.textContent = 'Tab name is required.';
      renameTabError.hidden = false;
      return;
    }
    try {
      await api('tab_rename', { tab: tab.id, name });
      renameTabDialog.close();
      await pollSpacesOnce();
    } catch (err) {
      renameTabError.textContent = errorMessage(err);
      renameTabError.hidden = false;
    }
  });

  // Start tab
  el.btnStartTab.addEventListener('click', async () => {
    const tab = getSelectedTab();
    if (!tab) {
      return;
    }
    try {
      await api('tab_start', { tab: tab.id });
      await pollSpacesOnce();
      attachTab(tab.id);
    } catch (err) {
      setStatus(errorMessage(err), true);
    }
  });

  // Confirm dialog (Close Tab / Remove Space / Remove Repo)
  const confirmDialog = document.getElementById('confirm-dialog');
  const confirmForm = document.getElementById('confirm-form');
  const confirmTitle = document.getElementById('confirm-title');
  const confirmMessage = document.getElementById('confirm-message');
  const confirmExtraRow = document.getElementById('confirm-extra-row');
  const confirmExtraCheckbox = document.getElementById('confirm-extra-checkbox');
  const confirmExtraLabel = document.getElementById('confirm-extra-label');
  const confirmError = document.getElementById('confirm-error');
  let confirmAction = null;

  function openConfirm(opts) {
    confirmTitle.textContent = opts.title;
    confirmMessage.textContent = opts.message;
    confirmError.hidden = true;
    if (opts.extraLabel) {
      confirmExtraRow.hidden = false;
      confirmExtraLabel.textContent = opts.extraLabel;
      confirmExtraCheckbox.checked = Boolean(opts.extraChecked);
    } else {
      confirmExtraRow.hidden = true;
    }
    confirmAction = opts.onConfirm;
    confirmDialog.showModal();
  }

  document.getElementById('btn-confirm-cancel').addEventListener('click', () => {
    confirmDialog.close();
  });

  confirmForm.addEventListener('submit', async (ev) => {
    ev.preventDefault();
    if (!confirmAction) {
      return;
    }
    try {
      await confirmAction(confirmExtraCheckbox.checked);
      confirmDialog.close();
      await pollSpacesOnce();
    } catch (err) {
      confirmError.textContent = errorMessage(err);
      confirmError.hidden = false;
      setStatus(errorMessage(err), true);
    }
  });

  el.btnCloseTab.addEventListener('click', () => {
    const tab = getSelectedTab();
    if (!tab) {
      return;
    }
    openConfirm({
      title: 'Close Tab',
      message: 'Close tab "' + (tab.name || tab.id) + '"?',
      onConfirm: async () => {
        await api('tab_close', { tab: tab.id });
      }
    });
  });

  function confirmRemoveSpace(spaceName) {
    openConfirm({
      title: 'Remove Space',
      message: 'Remove space "' + spaceName + '"? Uncommitted changes are never discarded, but ignored files (such as .env or build output) are deleted.',
      extraLabel: 'Close running tabs before removing',
      extraChecked: false,
      onConfirm: async (closeTabs) => {
        await api('space_remove', { space: spaceName, close_tabs: closeTabs });
        setStatus('Removed space ' + spaceName, false);
      }
    });
  }

  function confirmRemoveRepo(repoName) {
    openConfirm({
      title: 'Remove Repository',
      message: 'Remove repository "' + repoName + '" from Atalaya?',
      onConfirm: async () => {
        await api('repo_remove', { name: repoName });
        setStatus('Removed repository ' + repoName, false);
      }
    });
  }

  // Cleanup dialog
  const cleanupDialog = document.getElementById('cleanup-dialog');
  const cleanupList = document.getElementById('cleanup-list');
  const cleanupError = document.getElementById('cleanup-error');
  const btnCleanupExecute = document.getElementById('btn-cleanup-execute');

  async function runCleanupDryRun() {
    cleanupError.hidden = true;
    cleanupList.replaceChildren();
    btnCleanupExecute.disabled = true;
    try {
      const items = await api('space_clean', { dry_run: true });
      const list = Array.isArray(items) ? items : [];
      if (list.length === 0) {
        const li = document.createElement('li');
        li.textContent = 'No spaces evaluated.';
        cleanupList.append(li);
        return;
      }
      let anyRemovable = false;
      for (const item of list) {
        if (item.action === 'would_remove') {
          anyRemovable = true;
        }
        const li = document.createElement('li');
        const reason = item.reason ? ' — ' + item.reason : '';
        li.textContent = item.space + ': ' + item.action + reason;
        cleanupList.append(li);
      }
      btnCleanupExecute.disabled = !anyRemovable;
    } catch (err) {
      cleanupError.textContent = errorMessage(err);
      cleanupError.hidden = false;
    }
  }

  el.btnCleanup.addEventListener('click', () => {
    cleanupDialog.showModal();
    runCleanupDryRun();
  });

  document.getElementById('btn-cleanup-close').addEventListener('click', () => {
    cleanupDialog.close();
  });

  document.getElementById('btn-cleanup-refresh').addEventListener('click', () => {
    runCleanupDryRun();
  });

  btnCleanupExecute.addEventListener('click', async () => {
    cleanupError.hidden = true;
    try {
      const results = await api('space_clean', { dry_run: false });
      cleanupList.replaceChildren();
      for (const item of Array.isArray(results) ? results : []) {
        const li = document.createElement('li');
        const reason = item.reason ? ' — ' + item.reason : '';
        li.textContent = item.space + ': ' + item.action + reason;
        cleanupList.append(li);
      }
      btnCleanupExecute.disabled = true;
      await pollSpacesOnce();
      setStatus('Cleanup completed.', false);
    } catch (err) {
      cleanupError.textContent = errorMessage(err);
      cleanupError.hidden = false;
    }
  });

  // Settings dialog
  const settingsDialog = document.getElementById('settings-dialog');
  const settingsForm = document.getElementById('settings-form');
  const settingScrollback = document.getElementById('setting-scrollback');
  const settingRestoreShells = document.getElementById('setting-restore-shells');
  const settingRestoreAgents = document.getElementById('setting-restore-agents');
  const settingCleanupAuto = document.getElementById('setting-cleanup-auto');
  const settingCleanupIdle = document.getElementById('setting-cleanup-idle');
  const settingsError = document.getElementById('settings-error');

  el.btnSettings.addEventListener('click', async () => {
    settingsError.hidden = true;
    try {
      const s = await invoke('settings_get');
      settingScrollback.value = String(s.scrollback_lines);
      settingRestoreShells.checked = Boolean(s.restore_shells);
      settingRestoreAgents.checked = Boolean(s.restore_agents);
      settingCleanupAuto.checked = Boolean(s.cleanup_automatic);
      settingCleanupIdle.value = String(s.cleanup_idle_minutes);
      term.options.scrollback = s.scrollback_lines;
      settingsDialog.showModal();
    } catch (err) {
      setStatus(errorMessage(err), true);
    }
  });

  document.getElementById('btn-settings-cancel').addEventListener('click', () => {
    settingsDialog.close();
  });

  settingsForm.addEventListener('submit', async (ev) => {
    ev.preventDefault();
    const parsed = Lib.parseSettingsForm({
      scrollback_lines: settingScrollback.value,
      restore_shells: settingRestoreShells.checked,
      restore_agents: settingRestoreAgents.checked,
      cleanup_automatic: settingCleanupAuto.checked,
      cleanup_idle_minutes: settingCleanupIdle.value
    });
    if (!parsed.ok) {
      settingsError.textContent = parsed.error;
      settingsError.hidden = false;
      return;
    }
    try {
      await invoke('settings_save', { settings: parsed.settings });
      term.options.scrollback = parsed.settings.scrollback_lines;
      settingsDialog.close();
      setStatus('Settings saved.', false);
    } catch (err) {
      settingsError.textContent = errorMessage(err);
      settingsError.hidden = false;
    }
  });

  // View tab switching & refresh buttons
  for (const btn of el.viewTabs) {
    btn.addEventListener('click', () => {
      setView(btn.dataset.view);
    });
  }
  el.btnRefreshDiff.addEventListener('click', () => loadDiff());
  el.btnRefreshPr.addEventListener('click', () => loadPr());

  // Initialize
  invoke('settings_get')
    .then((s) => {
      if (s && Number.isInteger(s.scrollback_lines)) {
        term.options.scrollback = s.scrollback_lines;
      }
    })
    .catch(() => {});

  pollSpacesOnce().then(() => {
    schedulePoll();
  });
})();
