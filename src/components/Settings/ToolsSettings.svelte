<script lang="ts">
	// Settings "Tools" tab: local tooling overrides. v1 = the ffmpeg path
	// (tiny-variant escape hatch). The path is probed with `-version` only
	// (probe_ffmpeg_path allowlists the ffmpeg/ffprobe basename), and on Save
	// the settings store mirrors it into the backend locator chain.
	import { invoke, isTauri } from '@tauri-apps/api/core';
	import { onMount } from 'svelte';
	import { flashToast } from '$lib/flashToast';
	import { formatBytes } from '$lib/formatBytes';
	import ChromeIcon from '../ChromeIcon.svelte';
	import '../composer-modal.css';

	let {
		draft,
		ondraftchange,
	} = $props<{
		draft: {
			tools: { ffmpegPath: string };
			carousel: { immersiveSnaps: boolean; autoScroll: 'off' | 'steady' | 'fast' };
			experimental: { composePipes: boolean };
		};
		ondraftchange: (m: (d: any) => void) => void;
	}>();

	let testing = $state(false);
	let probeStatus = $state<'idle' | 'ok' | 'none'>('idle');
	let probeLabel = $state('');

	function setFfmpegPath(v: string) {
		probeStatus = 'idle';
		probeLabel = '';
		ondraftchange((d: any) => {
			d.tools = { ...d.tools, ffmpegPath: v };
		});
	}

	async function testPath() {
		const p = draft.tools.ffmpegPath.trim();
		if (!p) {
			probeStatus = 'idle';
			probeLabel = 'Enter a path to test';
			return;
		}
		if (!isTauri()) {
			probeStatus = 'idle';
			probeLabel = 'Desktop only';
			return;
		}
		testing = true;
		try {
			const r = (await invoke('probe_ffmpeg_path', { path: p })) as {
				source: string;
				path: string;
				versionLine: string;
			};
			if (r.source === 'none') {
				probeStatus = 'none';
				probeLabel = 'Not a working ffmpeg executable';
			} else {
				probeStatus = 'ok';
				probeLabel = r.versionLine || 'ok';
			}
		} catch (e) {
			probeStatus = 'none';
			probeLabel = String(e);
		} finally {
			testing = false;
		}
	}

	function clearPath() {
		ondraftchange((d: any) => {
			d.tools = { ...d.tools, ffmpegPath: '' };
		});
		probeStatus = 'idle';
		probeLabel = '';
		flashToast('ffmpeg path cleared', 'info');
	}

	function setImmersiveSnaps(v: boolean) {
		ondraftchange((d: any) => {
			d.carousel = { ...d.carousel, immersiveSnaps: v };
		});
	}

	function setAutoScrollMode(mode: 'off' | 'steady' | 'fast') {
		ondraftchange((d: any) => {
			d.carousel = { ...d.carousel, autoScroll: mode };
		});
	}

	function setComposePipes(v: boolean) {
		ondraftchange((d: any) => {
			d.experimental = { ...d.experimental, composePipes: v };
		});
	}

	// ── Storage accounting (S5) ───────────────────────────────────────────────
	// Maintenance actions only: local state, never the settings draft callback
	// — the S3 dirty-close guard must not trip on viewing/deleting storage.
	// Keys mirror the Rust portability structs verbatim (no rename_all).

	interface BackupInfo {
		name: string;
		bytes: number;
		modified_unix: number;
	}

	interface ProjectUsage {
		id: string;
		name: string;
		bytes: number;
	}

	interface StorageUsage {
		db_bytes: number;
		data_dir: string;
		backups: BackupInfo[];
		projects: ProjectUsage[];
		total_bytes: number;
	}

	let usage = $state<StorageUsage | null>(null);
	let usageLoading = $state(false);
	let usageError = $state('');
	let deletingBackup = $state('');

	async function loadUsage() {
		if (!isTauri()) return;
		usageLoading = true;
		usageError = '';
		try {
			usage = await invoke<StorageUsage>('storage_usage');
		} catch (e) {
			console.error('[ToolsSettings] storage_usage failed:', e);
			usageError = String(e);
		} finally {
			usageLoading = false;
		}
	}

	async function deleteBackup(name: string) {
		if (!isTauri() || deletingBackup) return;
		deletingBackup = name;
		try {
			await invoke('delete_db_backup', { input: { name } });
			flashToast(`Deleted backup ${name}`, 'info');
			await loadUsage();
		} catch (e) {
			console.error('[ToolsSettings] delete_db_backup failed:', e);
			usageError = String(e);
		} finally {
			deletingBackup = '';
		}
	}

	async function openDataFolder() {
		if (!isTauri()) return;
		try {
			await invoke('open_data_folder');
		} catch (e) {
			console.error('[ToolsSettings] open_data_folder failed:', e);
			usageError = String(e);
		}
	}

	onMount(() => {
		void loadUsage();
	});
</script>

<div class="tools-settings">
	<div class="tools-header">
		<h4 class="tools-title">ffmpeg</h4>
		<span class="tools-sub">
			Used for session video composition. Empty = use the bundled binary (Full build) or system $PATH.
		</span>
	</div>

	<label class="form-label" for="ffmpeg-path">ffmpeg executable path</label>
	<div class="ffmpeg-row">
		<input
			id="ffmpeg-path"
			type="text"
			class="modal-input ffmpeg-input"
			value={draft.tools.ffmpegPath}
			oninput={(e) => setFfmpegPath(e.currentTarget.value)}
			placeholder="e.g. C:\Tools\ffmpeg\bin\ffmpeg.exe"
			spellcheck="false"
		/>
		<button class="btn-test" onclick={testPath} disabled={testing}>
			{testing ? 'Testing…' : 'Test'}
		</button>
		{#if draft.tools.ffmpegPath}
			<button class="btn-clear" onclick={clearPath} title="Clear path" aria-label="Clear path"><ChromeIcon id="error" size={14} /></button>
		{/if}
	</div>

	{#if probeStatus === 'ok'}
		<div class="probe-line probe-ok" aria-live="polite"><ChromeIcon id="success" size={14} /> {probeLabel}</div>
	{:else if probeStatus === 'none'}
		<div class="probe-line probe-err" aria-live="polite"><ChromeIcon id="error" size={14} /> {probeLabel}</div>
	{:else if probeLabel}
		<div class="probe-line" aria-live="polite">{probeLabel}</div>
	{/if}
	<div class="tools-divider" role="separator"></div>

	<div class="tools-header">
		<h4 class="tools-title">Storage</h4>
		<span class="tools-sub">On-disk accounting for the database, its backups, and project media.</span>
	</div>

	{#if !isTauri()}
		<p class="storage-note">Storage accounting is available in the desktop app.</p>
	{:else}
		{#if usageError}
			<div class="storage-error" role="alert">{usageError}</div>
		{/if}

		<span class="form-label">Data folder</span>
		<div class="storage-row">
			<span class="storage-path">{usage?.data_dir ?? '…'}</span>
			<span class="storage-actions">
				<button class="btn-test" onclick={openDataFolder} disabled={!usage}>Open folder</button>
				<button class="btn-test" onclick={loadUsage} disabled={usageLoading}>{usageLoading ? 'Refreshing…' : 'Refresh'}</button>
			</span>
		</div>

		{#if usageLoading && !usage}
			<p class="storage-note">Loading storage usage…</p>
		{:else if usage}
			<div class="storage-row">
				<span class="storage-name">Database</span>
				<span class="storage-meta">{formatBytes(usage.db_bytes)}</span>
			</div>

			<span class="form-label">Backups</span>
			{#if usage.backups.length === 0}
				<p class="storage-note">No DB backups yet — one is copied automatically before the first migration of each app version.</p>
			{:else}
				{#each usage.backups as backup (backup.name)}
					<div class="storage-row">
						<span class="storage-name storage-mono">{backup.name}</span>
						<span class="storage-meta">{formatBytes(backup.bytes)} · {new Date(backup.modified_unix * 1000).toLocaleString()}</span>
						<button class="storage-delete-btn" onclick={() => deleteBackup(backup.name)} disabled={deletingBackup === backup.name}>
							{deletingBackup === backup.name ? 'Deleting…' : 'Delete'}
						</button>
					</div>
				{/each}
			{/if}

			<span class="form-label">Projects on disk</span>
			{#if usage.projects.length === 0}
				<p class="storage-note">No projects yet.</p>
			{:else}
				{#each usage.projects as project (project.id)}
					<div class="storage-row">
						<span class="storage-name">{project.name}</span>
						<span class="storage-meta">{formatBytes(project.bytes)}</span>
					</div>
				{/each}
			{/if}

			<div class="storage-row storage-total">
				<span class="storage-name">Total tracked</span>
				<span class="storage-meta">{formatBytes(usage.total_bytes)}</span>
			</div>
		{/if}
	{/if}

	<div class="tools-divider" role="separator"></div>

	<div class="tools-header">
		<h4 class="tools-title">Immersive Snaps</h4>
		<span class="tools-sub">
			Top-panel carousel treatment. Bound to the profile preset — the [i] / [>] / [>>]
			buttons in the carousel mirror these values.
		</span>
	</div>

	<label class="immersive-check">
		<input
			type="checkbox"
			checked={draft.carousel.immersiveSnaps}
			onchange={() => setImmersiveSnaps(!draft.carousel.immersiveSnaps)}
		/>
		<span>Immersive Snaps — dissolve treatment on frame moves</span>
	</label>
	<span class="note">Off = plain strip (no grain / accent wave); on = the accent dissolve.</span>

	<div class="field">
		<span class="field-label">Auto-scroll</span>
		<div class="radio-row" role="radiogroup" aria-label="Auto-scroll">
			<label>
				<input
					type="radio" name="immersive-autoscroll"
					checked={draft.carousel.autoScroll === 'off'}
					onchange={() => setAutoScrollMode('off')}
				/>
				Off — no automatic frame scrolling
			</label>
			<label>
				<input
					type="radio" name="immersive-autoscroll"
					checked={draft.carousel.autoScroll === 'steady'}
					onchange={() => setAutoScrollMode('steady')}
				/>
				Steady [>] — consistent slow pace
			</label>
			<label>
				<input
					type="radio" name="immersive-autoscroll"
					checked={draft.carousel.autoScroll === 'fast'}
					onchange={() => setAutoScrollMode('fast')}
				/>
				Fast [>>] — quick snaps, 0.8s idle at each
			</label>
		</div>
		<span class="note">Manual drag / wheel / step buttons only PAUSE auto-scroll; it resumes after a short cooldown.</span>
	</div>

	<div class="tools-divider" role="separator"></div>

	<div class="tools-header">
		<h4 class="tools-title">Experimental</h4>
		<span class="tools-sub">
			Opt-in changes that are off by default. When a gate is off the classic
			behavior runs and the related per-pipe toggles are hidden.
		</span>
	</div>

	<label class="immersive-check">
		<input
			type="checkbox"
			checked={draft.experimental.composePipes}
			onchange={() => setComposePipes(!draft.experimental.composePipes)}
		/>
		<span>Experimental compose pipes</span>
	</label>
	<span class="note">
		When on, the session-video Compose button and the session-generation
		auto-compose may drop one 8n+1 keyframe interval off each <b>interior</b>
		pipe's clip head, so the splice lands in stable content instead of a
		visible cut. Pipe 1 (the first) is never trimmed. When off, the classic
		back-to-back lossless splice runs.
	</span>
	</div>

<style>
	.tools-settings {
		display: flex;
		flex-direction: column;
		gap: 8px;
		padding: 14px 16px;
	}

	.tools-header {
		display: flex;
		flex-direction: column;
		gap: 2px;
		margin-bottom: 4px;
	}

	.tools-title {
		font-size: 0.9rem;
		font-weight: 700;
		color: var(--text-primary, #fff);
	}

	.tools-sub {
		font-size: 0.72rem;
		color: var(--text-muted, #71717a);
	}

	.form-label {
		font-size: 0.72rem;
		color: var(--text-secondary, #a1a1aa);
		text-transform: uppercase;
		letter-spacing: 0.05em;
	}

	.ffmpeg-row {
		display: flex;
		align-items: center;
		gap: 8px;
	}

	.ffmpeg-input {
		flex: 1;
	}

	.btn-test {
		padding: 5px 12px;
		font-size: 0.75rem;
		border-radius: 5px;
		border: 1px solid var(--border-color, #3f3f46);
		background: var(--bg-tertiary, #27272a);
		color: var(--text-primary, #fff);
		cursor: pointer;
		transition: all 0.15s;
	}

	.btn-test:hover:not(:disabled) {
		border-color: var(--accent-color, #ff3e00);
	}

	.btn-test:disabled {
		opacity: 0.5;
		cursor: default;
	}

	.btn-clear {
		width: 26px;
		height: 26px;
		border-radius: 50%;
		border: 1px solid var(--border-color, #3f3f46);
		background: transparent;
		color: var(--text-muted, #71717a);
		cursor: pointer;
		display: flex;
		align-items: center;
		justify-content: center;
	}

	.btn-clear:hover {
		color: var(--text-primary, #fff);
		border-color: var(--accent-color, #ff3e00);
	}

	.probe-line {
		font-size: 0.72rem;
		color: var(--text-muted, #71717a);
		font-family: var(--font-mono, 'JetBrains Mono', monospace);
		display: flex;
		align-items: center;
		gap: 4px;
	}

	.probe-ok {
		color: var(--success-color, #4ade80);
	}

	.probe-err {
		color: var(--error-color, #f87171);
	}

	.tools-divider {
		height: 1px;
		background: var(--border-color, #3f3f46);
		margin: 4px 0;
	}

	.immersive-check {
		display: flex;
		align-items: center;
		gap: 8px;
		font-size: 0.8rem;
		color: var(--text-secondary, #a1a1aa);
		cursor: pointer;
	}

	.immersive-check input {
		accent-color: var(--accent-color, #ff3e00);
	}

	.field {
		display: flex;
		flex-direction: column;
		gap: 6px;
	}

	.field-label {
		font-size: 0.72rem;
		font-weight: 500;
		color: var(--text-secondary, #a1a1aa);
		text-transform: uppercase;
		letter-spacing: 0.05em;
	}

	.radio-row {
		display: flex;
		flex-direction: column;
		gap: 6px;
	}

	.radio-row label {
		display: flex;
		align-items: center;
		gap: 8px;
		font-size: 0.8rem;
		color: var(--text-secondary, #a1a1aa);
		cursor: pointer;
	}

	.radio-row input {
		accent-color: var(--accent-color, #ff3e00);
	}

	.note {
		font-size: 0.68rem;
		color: var(--text-muted, #71717a);
	}

	/* S5 storage accounting: rows reuse .form-label/.tools-title sizing tokens. */
	.storage-note {
		font-size: 0.72rem;
		color: var(--text-muted, #71717a);
		margin: 0;
	}

	.storage-error {
		font-size: 0.72rem;
		color: var(--error-color, #f87171);
	}

	.storage-row {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 8px;
		padding: 3px 0;
		border-bottom: 1px solid var(--border-color, #3f3f46);
	}

	.storage-name {
		font-size: 0.78rem;
		color: var(--text-primary, #fff);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	.storage-mono {
		font-family: var(--font-mono, 'JetBrains Mono', monospace);
		font-size: 0.72rem;
	}

	.storage-path {
		font-family: var(--font-mono, 'JetBrains Mono', monospace);
		font-size: 0.72rem;
		color: var(--text-secondary, #a1a1aa);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	.storage-meta {
		font-size: 0.72rem;
		color: var(--text-muted, #71717a);
		white-space: nowrap;
	}

	.storage-actions {
		display: flex;
		align-items: center;
		gap: 6px;
		flex-shrink: 0;
	}

	.storage-delete-btn {
		padding: 3px 8px;
		font-size: 0.72rem;
		border-radius: 5px;
		border: 1px solid var(--border-color, #3f3f46);
		background: transparent;
		color: var(--error-color, #f87171);
		cursor: pointer;
		flex-shrink: 0;
	}

	.storage-delete-btn:hover:not(:disabled) {
		border-color: var(--error-color, #f87171);
	}

	.storage-delete-btn:disabled {
		opacity: 0.5;
		cursor: default;
	}

	.storage-total {
		border-bottom: none;
		margin-top: 2px;
	}

	.storage-total .storage-name,
	.storage-total .storage-meta {
		font-weight: 700;
		color: var(--text-primary, #fff);
	}

</style>
