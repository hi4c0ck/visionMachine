<script lang="ts">
  import type { ProjectData, SessionData, TrashItem } from '$types';
  import type { OnboardingStep, OnboardingStepId } from '$lib/onboarding';
  import { APP_CONSTANTS } from '$constants';
  import ChromeIcon from './ChromeIcon.svelte';

  let {
    projects, 
    selectedProjectId, 
    selectedSessionId,
    onselectproject,
    onselectsession,
    oncreateproject,
    ondeleteproject,
    oncreatesession,
    onrenamesession,
    ondeletesession,
    onopenprojectfolder,
    onopensessionfolder,
    oncopysession,
    onexportproject,
    exportBusyId = null,
    onimportproject,
    importBusy = false,
    trashedItems = [],
    onrestoreproject,
    onrestoresession,
    onpurgeproject,
    onpurgesession,
    onboardingSteps = undefined,
    createProjectSignal = 0,
    onstepaction,
    ondismissonboarding,
  } = $props<{
    projects: ProjectData[];
    selectedProjectId: string | null;
    selectedSessionId: string | null;
    onselectproject: (projectId: string) => void;
    onselectsession: (sessionId: string) => void;
    oncreateproject: (input: { name: string; path?: string }) => void;
    ondeleteproject: (projectId: string) => void;
    oncreatesession: (projectId: string) => void;
    onrenamesession: (sessionId: string, newName: string) => void;
    ondeletesession: (projectId: string, sessionId: string) => void;
    /** Open a folder picker and set the project's directory_path. */
    onopenprojectfolder?: (projectId: string) => void;
    /** Open a folder picker and set the session's directory_path. */
    onopensessionfolder?: (sessionId: string) => void;
    /** Duplicate the session (full copy, new name + id). */
    oncopysession?: (sessionId: string) => void;
    /** S5: export this project as a .zip archive. */
    onexportproject?: (projectId: string) => void;
    /** S5: project id currently exporting (disables its export button). */
    exportBusyId?: string | null;
    /** S5: import a project from a .zip archive into the current profile. */
    onimportproject?: () => void;
    /** S5: an import is in flight (disables the import button). */
    importBusy?: boolean;
    /** S1: Trash (soft-deleted) entries; the Trash section hides when empty. */
    trashedItems?: TrashItem[];
    onrestoreproject?: (projectId: string) => void;
    onrestoresession?: (sessionId: string) => void;
    onpurgeproject?: (projectId: string) => void;
    onpurgesession?: (sessionId: string) => void;
    /** S6: getting-started steps; undefined hides the checklist card. */
    onboardingSteps?: OnboardingStep[];
    /** S6: bump to open the create-project modal from outside the panel. */
    createProjectSignal?: number;
    /** S6: checklist step action (settings / create project / sample…). */
    onstepaction?: (id: OnboardingStepId) => void;
    /** S6: dismiss the checklist (Workspace persists the dismissal). */
    ondismissonboarding?: () => void;
  }>();

  // Modal state
  let showCreateProjectModal = $state(false);
  let newProjectName = $state('');
  let specifyPath = $state(false);
  let customPath = $state('');

  function openCreateProject() {
    showCreateProjectModal = true;
    newProjectName = '';
    specifyPath = false;
    customPath = '';
  }

  // S6: external create-project requests (onboarding / empty-state CTAs)
  // bump a signal counter; a plain latch var (not $state) consumes each
  // bump exactly once without re-entering the effect.
  let lastCreateSignal = 0;
  $effect(() => {
    if (createProjectSignal && createProjectSignal !== lastCreateSignal) {
      lastCreateSignal = createProjectSignal;
      openCreateProject();
    }
  });
  const onboardingDoneCount = $derived(onboardingSteps?.filter((s: OnboardingStep) => s.done).length ?? 0);

  function closeCreateProjectModal() {
    showCreateProjectModal = false;
  }

  function confirmCreateProject() {
    if (!newProjectName.trim()) return;
    
    oncreateproject({
      name: newProjectName.trim(),
      path: specifyPath ? customPath : undefined,
    });
    closeCreateProjectModal();
  }

  function handleKeyDown(e: KeyboardEvent) {
    if (e.key === 'Enter') {
      confirmCreateProject();
    }
  }

  function handleSelectProject(projectId: string) {
    onselectproject(projectId);
  }

  function handleSelectSession(sessionId: string) {
    onselectsession(sessionId);
  }

  function handleDeleteProject(projectId: string) {
    ondeleteproject(projectId);
  }

  function handleOpenProjectFolder(projectId: string) {
    onopenprojectfolder?.(projectId);
  }

  function handleOpenSessionFolder(sessionId: string) {
    onopensessionfolder?.(sessionId);
  }

  function handleCopySession(sessionId: string) {
    oncopysession?.(sessionId);
  }

  function handleAddSession(projectId: string) {
    oncreatesession(projectId);
  }

  function handleRenameSession(sessionId: string, newName: string) {
    onrenamesession(sessionId, newName);
  }

  function handleDeleteSession(projectId: string, sessionId: string) {
    ondeletesession(projectId, sessionId);
  }

  // S1 Trash section state + dispatchers (Workspace owns confirm/restore/
  // purge; the panel only renders rows and emits intent).
  let trashOpen = $state(false);

  function handleRestoreTrashItem(item: TrashItem) {
    if (item.kind === 'project') onrestoreproject?.(item.id);
    else onrestoresession?.(item.id);
  }

  function handlePurgeTrashItem(item: TrashItem) {
    if (item.kind === 'project') onpurgeproject?.(item.id);
    else onpurgesession?.(item.id);
  }

  function trashDate(iso: string): string {
    return iso?.slice(0, 10) ?? '';
  }
</script>

<div class="projects-panel">
  <div class="panel-header">
    <span class="panel-title">{APP_CONSTANTS.strings.project}</span>
    <span class="panel-header-actions">
      {#if onimportproject}<button class="import-btn" disabled={importBusy} onclick={onimportproject} title="Import project (.zip)">Import</button>{/if}
      <button class="add-btn" onclick={openCreateProject} title="Create Project">+</button>
    </span>
  </div>

  {#if onboardingSteps?.length}
    <div class="onboarding-card">
      <div class="onboarding-head">
        <span class="onboarding-title">Getting started</span>
        <span class="onboarding-progress">{onboardingDoneCount} of {onboardingSteps.length}</span>
        <button class="onboarding-dismiss" aria-label="Dismiss" onclick={() => ondismissonboarding?.()}>×</button>
      </div>
      {#each onboardingSteps as step (step.id)}
        <div class="onboarding-row">
          {#if step.done}
            <ChromeIcon id="success" size={14} />
          {:else}
            <span class="onboarding-dot" aria-hidden="true"></span>
          {/if}
          <span class="onboarding-label" class:done={step.done}>{step.label}</span>
          {#if !step.done && step.actionLabel && onstepaction}
            <button class="onboarding-action" onclick={() => onstepaction(step.id)}>{step.actionLabel}</button>
          {/if}
        </div>
      {/each}
    </div>
  {/if}

  {#if projects.length === 0}
    <div class="empty-state">
      <p>No projects yet</p>
      <button class="btn-create" onclick={openCreateProject}>
        {APP_CONSTANTS.strings.createProject}
      </button>
    </div>
  {:else}
    <div class="projects-list">
      {#each projects as project (project.id)}
        <div
          class="project-item {selectedProjectId === project.id ? 'selected' : ''}"
          onclick={() => handleSelectProject(project.id)}
          role="button"
          tabindex="0"
          onkeydown={(e) => e.key === 'Enter' && handleSelectProject(project.id)}
        >
          <span class="project-icon"><ChromeIcon id="proj-folder" size={20} /></span>
          <span class="project-name">{project.name}</span>
          <span class="session-count">{project.sessions.length}</span>
          {#if onopenprojectfolder}
            <button
              class="project-action-btn"
              onclick={(e) => { e.stopPropagation(); handleOpenProjectFolder(project.id); }}
              title="Open folder"><ChromeIcon id="open-folder" size={16} /></button>
          {/if}
          {#if onexportproject}<button class="project-action-btn" disabled={exportBusyId === project.id} onclick={(e) => { e.stopPropagation(); onexportproject(project.id); }} title="Export project (.zip)"><ChromeIcon id="external" size={16} /></button>{/if}
          <button 
            class="delete-project-btn"
            onclick={(e) => { e.stopPropagation(); handleDeleteProject(project.id); }}
            title="Move to Trash"><ChromeIcon id="trash" size={14} /></button>
        </div>
        
        <!-- Sessions for this project -->
        {#if selectedProjectId === project.id}
          <div class="sessions-container">
            {#each project.sessions as session (session.id)}
              <div
                class="session-item {selectedSessionId === session.id ? 'selected' : ''}"
                onclick={() => handleSelectSession(session.id)}
                role="button"
                tabindex="0"
                onkeydown={(e) => e.key === 'Enter' && handleSelectSession(session.id)}
              >
                <span class="session-icon"><ChromeIcon id="proj-reel" size={20} /></span>
                <input 
                  type="text" 
                  class="session-name-input"
                  value={session.name}
                  oninput={(e) => handleRenameSession(session.id, e.currentTarget.value)}
                  onkeydown={(e) => {
                    // Enter: commit the rename and drop focus. Stop the
                    // bubble so the row-level Enter handler doesn't
                    // re-select the session mid-edit. Plain clicks still
                    // bubble to the row (standard tree behavior: clicking
                    // anywhere in the row — including the name field —
                    // selects the session); the authoritative-name fix in
                    // get_composer makes that re-select safe for renames.
                    if (e.key === 'Enter') {
                      e.preventDefault();
                      e.stopPropagation();
                      handleRenameSession(session.id, e.currentTarget.value);
                      e.currentTarget.blur();
                    }
                  }}
                  placeholder="Session name"
                />
                <span class="session-action-cluster">
                  {#if onopensessionfolder}
                    <button 
                      class="session-action-btn"
                      onclick={(e) => { e.stopPropagation(); handleOpenSessionFolder(session.id); }}
                      title="Open folder"><ChromeIcon id="open-folder" size={16} /></button>
                  {/if}
                  {#if oncopysession}
                    <button 
                      class="session-action-btn"
                      onclick={(e) => { e.stopPropagation(); handleCopySession(session.id); }}
                      title="Copy session"><ChromeIcon id="copy" size={14} /></button>
                  {/if}
                  <button 
                    class="delete-session-btn"
                    onclick={(e) => { e.stopPropagation(); handleDeleteSession(project.id, session.id); }}
                    title="Move to Trash"><ChromeIcon id="trash" size={14} /></button>
                </span>
              </div>
            {/each}
            
            <button class="add-session-btn" onclick={() => handleAddSession(project.id)}>
              + Add Session
            </button>
          </div>
        {/if}
      {/each}
    </div>
  {/if}

  <!-- S1 Trash: soft-deleted projects/sessions (restore or purge). -->
  {#if trashedItems.length > 0}
    <div class="trash-section">
      <button
        type="button"
        class="trash-header"
        onclick={() => (trashOpen = !trashOpen)}
        aria-expanded={trashOpen}
      >
        <span>Trash ({trashedItems.length})</span>
        <span class="trash-chevron" aria-hidden="true">{trashOpen ? '▾' : '▸'}</span>
      </button>
      {#if trashOpen}
        <div class="trash-list">
          {#each trashedItems as item (item.kind + ':' + item.id)}
            <div class="trash-item">
              <span class="trash-icon"><ChromeIcon id={item.kind === 'project' ? 'proj-folder' : 'proj-reel'} size={16} /></span>
              <span class="trash-meta">
                <span class="trash-name" title={item.name}>{item.name}</span>
                <span class="trash-sub">{item.kind === 'project' ? `${item.sessionCount ?? 0} session${item.sessionCount === 1 ? '' : 's'}` : `in ${item.projectName ?? ''}`} · {trashDate(item.deletedAt)}</span>
              </span>
              <button
                type="button"
                class="trash-restore-btn"
                onclick={(e) => { e.stopPropagation(); handleRestoreTrashItem(item); }}
                title="Restore">Restore</button>
              <button
                type="button"
                class="delete-project-btn"
                onclick={(e) => { e.stopPropagation(); handlePurgeTrashItem(item); }}
                title="Delete permanently"><ChromeIcon id="trash" size={14} /></button>
            </div>
          {/each}
        </div>
      {/if}
    </div>
  {/if}

  <!-- Create Project Modal -->
  {#if showCreateProjectModal}
    <div class="modal-backdrop" onclick={closeCreateProjectModal} role="presentation">
      <div class="modal" onclick={(e) => e.stopPropagation()} role="dialog" aria-modal="true" aria-labelledby="create-project-title">
        <div class="modal-header">
          <span class="modal-title" id="create-project-title">{APP_CONSTANTS.strings.createProject}</span>
          <button class="modal-close" onclick={closeCreateProjectModal} aria-label="Close"><ChromeIcon id="error" size={14} /></button>
        </div>
        
        <div class="modal-body">
          <label class="form-label">{APP_CONSTANTS.strings.projectName}</label>
          <input 
            type="text" 
            class="modal-input"
            bind:value={newProjectName}
            placeholder={APP_CONSTANTS.strings.projectNamePlaceholder}
            onkeydown={handleKeyDown}
          />
          
          <label class="checkbox-label">
            <input type="checkbox" bind:checked={specifyPath} />
            <span>{APP_CONSTANTS.strings.specifyPath}</span>
          </label>
          
          {#if specifyPath}
            <div class="path-section">
              <label class="form-label">{APP_CONSTANTS.strings.customPath}</label>
              <input 
                type="text" 
                class="modal-input path-input"
                bind:value={customPath}
                placeholder={APP_CONSTANTS.strings.customPathPlaceholder}
              />
            </div>
          {/if}
        </div>
        
        <div class="modal-footer">
          <button class="btn-cancel" onclick={closeCreateProjectModal}>{APP_CONSTANTS.strings.cancel}</button>
          <button 
            class="btn-confirm" 
            disabled={!newProjectName.trim()}
            onclick={confirmCreateProject}
          >
            {APP_CONSTANTS.strings.create}
          </button>
        </div>
      </div>
    </div>
  {/if}
</div>

<style>
  .projects-panel {
    display: flex;
    flex-direction: column;
    flex: 1;
    min-height: 0;
    background: var(--bg-secondary);
    border-right: 1px solid var(--panel-left-border);
    overflow: hidden; /* list scrolls inside, never behind the profile panel */
  }

  .panel-header {
    display: flex;
    justify-content: space-between;
    align-items: center;
    padding: 10px 12px;
    border-bottom: 1px solid var(--panel-left-border);
    background: var(--panel-left-bg);
  }

  .panel-title {
    /* Template A: natural-case section title. */
    font-size: 12px;
    font-weight: 700;
    color: var(--panel-left-text);
  }

  .add-btn {
    /* Template A: soft ghost square — whisper of a translucent surface,
      hairline, generous radius; accent wash on hover (no filled chip, no
      glow). */
    width: 22px;
    height: 22px;
    border-radius: 7px;
    background: color-mix(in srgb, var(--text-primary) 5%, transparent);
    color: var(--text-secondary);
    border: 1px solid var(--border);
    cursor: pointer;
    font-size: 14px;
    font-weight: 500;
    display: flex;
    align-items: center;
    justify-content: center;
    transition: all var(--transition-fast);
  }

  .add-btn:hover {
    background: var(--accent-bg);
    border-color: color-mix(in srgb, var(--accent) 50%, transparent);
    color: var(--text-primary);
  }

  .panel-header-actions {
    display: flex;
    align-items: center;
    gap: 6px;
  }

  /* S5: mirrors .add-btn anatomy as a small text button. */
  .import-btn {
    height: 22px;
    border-radius: 7px;
    background: color-mix(in srgb, var(--text-primary) 5%, transparent);
    color: var(--text-secondary);
    border: 1px solid var(--border);
    cursor: pointer;
    font-size: 11px;
    font-weight: 500;
    padding: 0 8px;
    display: flex;
    align-items: center;
    justify-content: center;
    transition: background var(--transition-fast), border-color var(--transition-fast), color var(--transition-fast);
  }

  .import-btn:hover:not(:disabled) {
    background: var(--bg-hover);
    border-color: var(--border-light);
    color: var(--text-primary);
  }

  .import-btn:disabled {
    opacity: 0.45;
    cursor: default;
  }

  /* S6: getting-started checklist card. */
  .onboarding-card {
    margin: 8px 10px 4px;
    padding: 10px 12px;
    border: 1px solid var(--border);
    border-radius: 8px;
    background: var(--bg-secondary);
  }

  .onboarding-head {
    display: flex;
    align-items: center;
    gap: 8px;
    margin-bottom: 6px;
  }

  .onboarding-title {
    font-size: 12px;
    font-weight: 600;
    color: var(--text-primary);
  }

  .onboarding-progress {
    font-size: 10px;
    color: var(--text-muted);
    margin-left: auto;
  }

  .onboarding-dismiss {
    width: 20px;
    height: 20px;
    border: none;
    background: transparent;
    color: var(--text-muted);
    cursor: pointer;
    font-size: 14px;
    line-height: 1;
    border-radius: 5px;
    display: flex;
    align-items: center;
    justify-content: center;
    transition: background var(--transition-fast), color var(--transition-fast);
  }

  .onboarding-dismiss:hover {
    background: var(--bg-hover);
    color: var(--text-primary);
  }

  .onboarding-row {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 3px 0;
    color: var(--text-secondary);
  }

  .onboarding-dot {
    width: 7px;
    height: 7px;
    border-radius: 50%;
    border: 1px solid var(--border-light);
    flex-shrink: 0;
    margin: 0 3px;
  }

  .onboarding-label {
    font-size: 12px;
    color: var(--text-secondary);
  }

  .onboarding-label.done {
    color: var(--text-muted);
  }

  /* Mirrors .import-btn anatomy as a small row-end action. */
  .onboarding-action {
    height: 22px;
    margin-left: auto;
    flex-shrink: 0;
    white-space: nowrap;
    border-radius: 6px;
    background: color-mix(in srgb, var(--text-primary) 5%, transparent);
    color: var(--text-secondary);
    border: 1px solid var(--border);
    cursor: pointer;
    font-size: 11px;
    font-weight: 500;
    padding: 0 8px;
    display: flex;
    align-items: center;
    justify-content: center;
    transition: background var(--transition-fast), border-color var(--transition-fast), color var(--transition-fast);
  }

  .onboarding-action:hover {
    background: var(--bg-hover);
    border-color: var(--border-light);
    color: var(--text-primary);
  }

  /* Projects List */
  .projects-list {
    flex: 1;
    overflow-y: auto;
    overflow-x: hidden;
    min-height: 0; /* shrinkable inside the flex column; content scrolls, not pushes */
    padding: 6px;
  }

  .project-item {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 7px 10px;
    border-radius: 6px;
    cursor: pointer;
    margin-bottom: 2px;
    transition: all var(--transition-fast);
    position: relative;
    border: 1px solid transparent;
    flex-shrink: 0; /* rows keep their size; the list scrolls instead */
  }

  .project-item:hover {
    background: var(--bg-hover);
  }

  .project-item.selected {
    /* Calm, real selection: a whisper of an accent wash + ONE hairline accent
       spine (inset shadow — no layout shift, unlike a wider border). Keeps the
       "which project" affordance clear without filling the row with color. */
    background: color-mix(in srgb, var(--accent) 8%, var(--bg-secondary));
    box-shadow: inset 2px 0 0 var(--accent);
  }

  .project-item.selected .project-name {
    color: var(--text-primary);
    font-weight: 600;
  }

  .project-icon {
    display: inline-flex;
    align-items: center;
    color: var(--text-muted);
  }

  .project-item.selected .project-icon {
    color: var(--accent);
  }

  .project-name {
    flex: 1;
    font-size: 12px;
    color: var(--text-primary);
    font-weight: 500;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .session-count {
    font-size: 10px;
    color: var(--text-muted);
    background: var(--bg-tertiary);
    padding: 1px 5px;
    border-radius: 8px;
    min-width: 18px;
    text-align: center;
  }

  .delete-project-btn {
    background: none;
    border: none;
    color: var(--text-muted);
    cursor: pointer;
    padding: 2px 4px;
    border-radius: 3px;
    opacity: 0;
    transition: opacity var(--transition-fast);
    display: inline-flex;
    align-items: center;
    justify-content: center;
  }

  .project-item:hover .delete-project-btn {
    opacity: 1;
  }

  .delete-project-btn:hover {
    background: var(--danger-bg);
    color: var(--danger-color);
  }

  .project-action-btn {
    background: none;
    border: none;
    cursor: pointer;
    padding: 2px 4px;
    border-radius: 3px;
    opacity: 0;
    color: var(--text-muted);
    transition: opacity var(--transition-fast), color var(--transition-fast);
    display: inline-flex;
    align-items: center;
    justify-content: center;
  }

  .project-item:hover .project-action-btn {
    opacity: 1;
  }

  .project-action-btn:hover {
    background: var(--bg-tertiary);
    color: var(--text-primary);
  }

  .project-action-btn:disabled,
  .project-item:hover .project-action-btn:disabled {
    opacity: 0.45;
    cursor: default;
  }

  /* Sessions Container */
  .sessions-container {
    margin-left: 12px;
    padding-left: 8px;
    border-left: 1px solid var(--panel-left-border);
  }

  .session-item {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 5px 8px;
    border-radius: 5px;
    cursor: pointer;
    margin-bottom: 1px;
    transition: all var(--transition-fast);
    border: 1px solid transparent;
    flex-shrink: 0; /* rows keep their size; the list scrolls instead */
  }

  .session-item:hover {
    background: var(--bg-hover);
  }

  .session-item.selected {
    /* Calm selection matching the project row: whisper accent wash + a hairline
       accent spine (inset shadow, no layout shift). */
    background: color-mix(in srgb, var(--accent) 8%, var(--bg-secondary));
    box-shadow: inset 2px 0 0 var(--accent);
  }

  .session-item.selected .session-name-input {
    color: var(--text-primary);
  }

  .session-icon {
    opacity: 0.9;
    display: inline-flex;
    align-items: center;
    color: var(--text-muted);
  }

  .session-item.selected .session-icon {
    color: var(--accent);
  }

  .session-name-input {
    flex: 1;
    min-width: 0; /* let long names ellipsize instead of pushing the action cluster off-screen */
    font-size: 11px;
    color: var(--text-primary);
    background: transparent;
    border: none;
    outline: none;
    padding: 2px 4px;
    font-family: inherit;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .session-name-input:focus {
    background: var(--bg-tertiary);
    border-radius: 3px;
  }



  /* Action cluster (open-folder / copy / delete): compact, theme-aware color
     so it's legible on both dark and light backgrounds, and never pushes the
     name input off the row. */
  .session-action-cluster {
    display: flex;
    align-items: center;
    gap: 1px;
    flex-shrink: 0;
  }

  .session-action-btn,
  .delete-session-btn {
    flex-shrink: 0;
    background: none;
    border: none;
    cursor: pointer;
    padding: 1px 3px;
    border-radius: 2px;
    color: var(--text-muted);
    transition: opacity var(--transition-fast), background var(--transition-fast), color var(--transition-fast);
    opacity: 0.55;
    display: inline-flex;
    align-items: center;
    justify-content: center;
  }

  .session-item:hover .session-action-btn,
  .session-item.selected .session-action-btn,
  .session-item:hover .delete-session-btn,
  .session-item.selected .delete-session-btn {
    opacity: 0.95;
  }

  .session-action-btn:hover {
    background: var(--bg-tertiary);
    color: var(--text-primary);
  }

  /* Trash: neutral gray at rest, danger tint only on hover. */
  .delete-session-btn:hover {
    background: var(--danger-bg);
    color: var(--danger-color);
  }

  .add-session-btn {
    /* Template A: soft ghost — whisper of a translucent surface, hairline,
       generous radius; recedes until hover. */
    width: 100%;
    padding: 5px;
    background: color-mix(in srgb, var(--text-primary) 4%, transparent);
    border: 1px solid var(--border);
    border-radius: 8px;
    color: var(--text-secondary);
    cursor: pointer;
    font-size: 10px;
    font-weight: 500;
    margin-top: 4px;
    transition: all var(--transition-fast);
    font-family: inherit;
  }

  .add-session-btn:hover {
    border-color: color-mix(in srgb, var(--accent) 50%, transparent);
    background: var(--accent-bg);
    color: var(--text-primary);
  }

  /* Empty State */
  .empty-state {
    padding: 24px 16px;
    text-align: center;
  }

  .empty-state p {
    font-size: 12px;
    color: var(--text-muted);
    margin-bottom: 12px;
  }

  .btn-create {
    /* Template A: quiet ghost CTA — transparent hairline, accent on hover,
       no glow. */
    padding: 8px 16px;
    background: transparent;
    color: var(--text-secondary);
    border: 1px solid var(--border);
    border-radius: 3px;
    cursor: pointer;
    font-size: 12px;
    font-weight: 500;
    transition: all var(--transition-fast);
  }

  .btn-create:hover {
    border-color: var(--accent);
    background: var(--accent-bg);
    color: var(--text-primary);
  }

  /* Modal */
  .modal-backdrop {
    position: fixed;
    inset: 0;
    background: rgba(0, 0, 0, 0.7);
    backdrop-filter: blur(4px);
    display: flex;
    align-items: center;
    justify-content: center;
    z-index: 1000;
  }

  .modal {
    background: var(--bg-elevated);
    border: 1px solid var(--border-light);
    border-radius: 12px;
    width: 400px;
    max-width: 90vw;
    display: flex;
    flex-direction: column;
    overflow: hidden;
    box-shadow: var(--shadow-lg);
  }

  .modal-header {
    display: flex;
    justify-content: space-between;
    align-items: center;
    padding: 14px 16px;
    border-bottom: 1px solid var(--border);
  }

  .modal-title {
    font-size: 14px;
    font-weight: 600;
    color: var(--text-primary);
  }

  .modal-close {
    background: none;
    border: none;
    color: var(--text-muted);
    cursor: pointer;
    padding: 4px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
  }

  .modal-close:hover {
    color: var(--text-primary);
  }

  .modal-body {
    padding: 16px;
    display: flex;
    flex-direction: column;
    gap: 12px;
  }

  .form-label {
    font-size: 10px;
    color: var(--text-muted);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: 0.08em;
  }

  .modal-input {
    width: 100%;
    padding: 10px 12px;
    background: var(--bg-tertiary);
    border: 1px solid var(--border);
    border-radius: 6px;
    color: var(--text-primary);
    font-size: 13px;
    font-family: inherit;
  }

  .modal-input:focus {
    outline: none;
    border-color: var(--border-light);
    box-shadow: 0 0 0 1px var(--border-light);
  }

  .path-input {
    font-family: 'JetBrains Mono', monospace;
    font-size: 12px;
  }

  .checkbox-label {
    display: flex;
    align-items: center;
    gap: 8px;
    cursor: pointer;
    font-size: 12px;
    color: var(--text-secondary);
  }

  .path-section {
    margin-top: 4px;
  }

  .modal-footer {
    padding: 12px 16px;
    border-top: 1px solid var(--border);
    display: flex;
    justify-content: flex-end;
    gap: 10px;
  }

  .btn-cancel {
    padding: 8px 16px;
    background: var(--bg-tertiary);
    color: var(--text-secondary);
    border: 1px solid var(--border);
    border-radius: 6px;
    box-shadow: inset 1px 1px 0 rgba(255, 255, 255, 0.16), inset -1px -1px 0 rgba(0, 0, 0, 0.5);
    cursor: pointer;
    font-size: 13px;
    font-family: inherit;
    transition: all var(--transition-fast);
  }

  .btn-cancel:hover {
    background: var(--bg-hover);
    border-color: var(--border-light);
  }

  .btn-confirm {
    padding: 8px 16px;
    background: var(--accent);
    color: #fff;
    border: none;
    border-radius: 6px;
    box-shadow: inset 1px 1px 0 rgba(255, 255, 255, 0.16), inset -1px -1px 0 rgba(0, 0, 0, 0.5);
    cursor: pointer;
    font-size: 13px;
    font-weight: 600;
    font-family: inherit;
    transition: all var(--transition-fast);
  }

  .btn-confirm:hover:not(:disabled) {
    box-shadow: inset 1px 1px 0 rgba(255, 255, 255, 0.22), inset -1px -1px 0 rgba(0, 0, 0, 0.5);
  }

  .btn-confirm:disabled {
    opacity: 0.5;
    cursor: not-allowed;
    transform: none;
    box-shadow: none;
  }

  /* S1 Trash section */
  .trash-section {
    border-top: 1px solid var(--panel-left-border);
    flex-shrink: 0;
  }

  .trash-header {
    width: 100%;
    display: flex;
    justify-content: space-between;
    align-items: center;
    padding: 8px 12px;
    background: transparent;
    border: none;
    color: var(--text-secondary);
    font-size: 12px;
    font-weight: 600;
    cursor: pointer;
    font-family: inherit;
  }

  .trash-header:hover {
    color: var(--text-primary);
  }

  .trash-chevron {
    font-size: 10px;
  }

  .trash-list {
    padding: 0 6px 8px;
    max-height: 220px;
    overflow-y: auto;
  }

  .trash-item {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 6px 8px;
    border-radius: 6px;
  }

  .trash-item:hover {
    background: var(--bg-hover);
  }

  .trash-icon {
    color: var(--text-muted);
    display: flex;
    flex-shrink: 0;
  }

  .trash-meta {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
  }

  .trash-name {
    font-size: 13px;
    color: var(--text-primary);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .trash-sub {
    font-size: 11px;
    color: var(--text-muted);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .trash-restore-btn {
    padding: 3px 9px;
    border-radius: 6px;
    border: 1px solid var(--border);
    background: var(--bg-tertiary);
    box-shadow: inset 1px 1px 0 rgba(255, 255, 255, 0.16), inset -1px -1px 0 rgba(0, 0, 0, 0.5);
    color: var(--text-secondary);
    font-size: 11px;
    font-weight: 600;
    cursor: pointer;
    font-family: inherit;
    flex-shrink: 0;
  }

  .trash-restore-btn:hover {
    color: var(--text-primary);
    border-color: var(--accent);
  }
</style>
