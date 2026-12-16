<script lang="ts">
	import { onMount, onDestroy } from 'svelte';
	import { invoke, isTauri } from '@tauri-apps/api/core';
	import Workspace from './components/Workspace.svelte';
	import Footer from './components/Footer.svelte';
	import ErrorHandler from './components/ErrorHandler.svelte';
	import WelcomeAccounts from './components/WelcomeAccounts.svelte';
	import WelcomeDeleteModal from './components/WelcomeDeleteModal.svelte';
	import WindowControls from './components/WindowControls.svelte';
	import DesignLab from './design-lab/DesignLab.svelte';
	import RamMonitor from './components/RamMonitor.svelte';
	import { APP_CONSTANTS } from '$constants';
	import { setBgIdle as setBgIdleModule } from '$lib/bgIdle';
	
	// State declarations - explicit reactive state
	// Show the name card only when no name is persisted; otherwise the
	// "cookie-like" restoration (vm-username) lands the user straight in
	// the workspace so re-entering the app never asks for the name again.
	let userName = $state('');
	let showWelcome = $state(false);
	let selectedTheme = $state('jetbrains-dark');
	let layoutMode = $state('landscape');
	let error = $state<string | null>(null);
	let runtimeError = $state<Error | null>(null);

	// ── DEV-only Design Lab (visual-language template gallery) ──────────────
	// Reach it by navigating to `#/design-lab` in the dev build
	// (http://localhost:1420/#/design-lab). `import.meta.env.DEV` is false in
	// every production build, so this branch is never compiled in and the
	// default startup path is unchanged. It also never writes to the composer
	// store, user projects, or localStorage — it renders a shared fixture.
	let devDesignLab = $state(false);
	$effect(() => {
		if (!import.meta.env.DEV) { devDesignLab = false; return; }
		const check = () => {
			devDesignLab = location.hash.toLowerCase().includes('design-lab');
		};
		check();
		window.addEventListener('hashchange', check);
		return () => window.removeEventListener('hashchange', check);
	});

	// Welcome-page account list (desktop only; empty in the browser).
	let accounts = $state<any[]>([]);
	let deleteTarget = $state<any | null>(null);
	let deleting = $state(false);
	let notice = $state('');
	
	// Derived state - properly reactive
	let isNameEmpty = $derived(!userName.trim().length);
	let canLogin = $derived(userName.trim().length > 0);
	
	// Functions
	function applyTheme(theme: string) {
		document.documentElement.setAttribute('data-theme', theme);
		localStorage.setItem('vm-theme', theme);
	}
	
	function handleLogin() {
		const name = userName.trim();
		if (!name) {
			error = 'Please enter your name';
			return;
		}
		showWelcome = false;
		try {
			localStorage.setItem('vm-username', name);
		} catch (e) {
			console.error('[App] Failed to save username:', e);
			error = 'Failed to save user data';
		}
	}
	
	function handleKeyDown(e: KeyboardEvent) {
		if (e.key === 'Enter') {
			handleLogin();
		}
	}
	
	function handleLogout() {
		// Forget the persisted name so the next launch asks for it again.
		try {
			localStorage.removeItem('vm-username');
		} catch (e) {
			console.error('[App] Failed to clear username:', e);
		}
		userName = '';
		deleteTarget = null;
		notice = '';
		showWelcome = true;
	}
	
	function handleThemeChange(theme: string) {
		selectedTheme = theme;
		applyTheme(theme);
	}
	
	function handleLayoutChange(mode: string) {
		layoutMode = mode;
		try {
			localStorage.setItem('vm-layout', mode);
		} catch (e) {
			console.error('[App] Failed to save layout:', e);
		}
	}
	
	// ── Welcome-page accounts ────────────────────────────────────────────
	async function loadAccounts() {
		if (!isTauri()) {
			accounts = [];
			return;
		}
		try {
			accounts = (await invoke('list_accounts')) as any[];
		} catch (e) {
			console.error('[App] Failed to load accounts:', e);
			accounts = [];
		}
	}

	// Row click = auto-login as that account.
	function handleAccountClick(account: any) {
		notice = '';
		userName = account.name;
		handleLogin();
	}

	// × click: confirm via modal when the account owns data,
	// otherwise delete directly (nothing to lose).
	function handleDeleteAccountClick(account: any) {
		notice = '';
		if (account.has_data) {
			deleteTarget = account;
		} else {
			performAccountDelete(account, false);
		}
	}

	async function performAccountDelete(account: any, deleteAllData: boolean) {
		if (!isTauri()) return;
		deleting = true;
		try {
			const result = (await invoke('delete_account', {
				input: { profile_id: account.id, delete_all_data: deleteAllData },
			})) as any;
			deleteTarget = null;
			notice = result?.cache_folder
				? `Data saved to ${result.cache_folder}`
				: `Account “${account.name}” deleted`;
			// Don't auto-login into a name whose account no longer exists.
			if (localStorage.getItem('vm-username') === account.name) {
				localStorage.removeItem('vm-username');
			}
			await loadAccounts();
		} catch (e) {
			console.error('[App] Failed to delete account:', e);
			error = `Failed to delete account: ${e}`;
		} finally {
			deleting = false;
		}
	}
	
	// Lifecycle
	onMount(() => {
		try {
			// Restore from localStorage
			const savedName = localStorage.getItem('vm-username');
			if (savedName) {
				userName = savedName;
				// A persisted name means the user already went through
				// onboarding — skip the welcome screen entirely.
			} else {
				showWelcome = true;
			}
			
			const savedTheme = localStorage.getItem('vm-theme');
			if (savedTheme) {
				selectedTheme = savedTheme;
			}
			
			const savedLayout = localStorage.getItem('vm-layout');
			if (savedLayout) {
				layoutMode = savedLayout;
			}
			
			applyTheme(selectedTheme);
			loadAccounts();

			// ── Background/idle GPU gate (items 1+2) ─────────────────────────
			// When the window loses focus (alt-tab) or is hidden (minimized):
			//   · the global `vm-bg-idle` class pauses EVERY CSS animation
			//     (bg-idle.css) — the ~20 infinite keyframe loops stop
			//     re-compositing on an unseen window;
			//   · the display <video> decode surfaces pause, releasing their
			//     hardware video-engine + texture memory;
			//   · the shared bgIdle flag is set so the FrameCarousel auto-
			//     scroll rAF loop (item 3) also stops.
			// On focus return: animations resume, looping previews replay,
			// and the carousel re-arms its transport. The offscreen capture
			// <video> in frameDecoder.ts is NEVER in the DOM, so it is
			// excluded by construction.
			const pauseDisplayVideos = () => {
				for (const v of Array.from(document.querySelectorAll('video[data-vm-display]'))) {
					(v as HTMLVideoElement).pause();
				}
			};
			const resumeDisplayVideos = () => {
				for (const v of Array.from(document.querySelectorAll('video[data-vm-display]'))) {
					const el = v as HTMLVideoElement;
					if (el.hasAttribute('autoplay')) void el.play().catch(() => {});
				}
			};
			const applyBgIdle = (idle: boolean) => {
				document.documentElement.classList.toggle('vm-bg-idle', idle);
				if (idle) pauseDisplayVideos();
				else resumeDisplayVideos();
				setBgIdleModule(idle);
			};
			const onVisChange = () => applyBgIdle(document.visibilityState === 'hidden');
			const onWinBlur = () => { if (document.visibilityState !== 'hidden') applyBgIdle(true); };
			const onWinFocus = () => { if (document.visibilityState === 'visible') applyBgIdle(false); };
			document.addEventListener('visibilitychange', onVisChange);
			window.addEventListener('blur', onWinBlur);
			window.addEventListener('focus', onWinFocus);
			if (document.visibilityState === 'hidden') applyBgIdle(true);
			onDestroy(() => {
				document.removeEventListener('visibilitychange', onVisChange);
				window.removeEventListener('blur', onWinBlur);
				window.removeEventListener('focus', onWinFocus);
				document.documentElement.classList.remove('vm-bg-idle');
			});

			// One-time reclaim of the legacy global `vm-projects` key. Older
			// builds mirrored the whole composer tree (now carrying base64
			// data URIs) into that key, and a single oversized value eats the
			// entire localStorage quota — every other setItem in the app fails
			// with QuotaExceeded. The key is now dead (its writer pipeline was
			// removed; real data lives in SQLite on desktop / the per-user
			// key in browser), so evicting it is safe and frees the quota.
			try {
				if (localStorage.getItem('vm-projects')) {
					localStorage.removeItem('vm-projects');
				}
			} catch (e) {
				console.error('[App] Failed to reclaim legacy vm-projects key:', e);
			}

			// Renderer liveness ping (backend `ui_heartbeat` checker): every 5 s
			// tell the backend the webview is alive; when the pings stop the
			// backend logs it — that distinguishes a dead renderer from a
			// wedged main thread on the next "frozen window" report.
			if (isTauri()) {
				const beat = () => void invoke('ui_heartbeat').catch(() => {});
				beat();
				const beatTimer = window.setInterval(beat, 5000);
				onDestroy(() => window.clearInterval(beatTimer));

				// The packaged webview has no visible console: forward uncaught
				// JS errors + unhandled promise rejections to the backend log
				// (`js_error_log`) so a wedged UI leaves a `[UI] js error` trace
				// instead of a silent "frozen window".
				const reportJsError = (kind: string, detail: unknown) => {
					const msg = detail instanceof Error
						? `${detail.name}: ${detail.message}\n${String(detail.stack ?? '').slice(0, 1500)}`
						: String(detail);
					void invoke('js_error_log', { message: `${kind}: ${msg}`.slice(0, 4000) }).catch(() => {});
				};
				window.addEventListener('error', (e) =>
					reportJsError(
						'window error',
						e.error ?? `${e.message} @ ${e.filename ?? '?'}:${e.lineno ?? 0}:${e.colno ?? 0}`,
					));
				window.addEventListener('unhandledrejection', (e) => reportJsError('unhandled rejection', e.reason));
			}
		} catch (e) {
			console.error('[App] Failed to restore state:', e);
			runtimeError = e instanceof Error ? e : new Error('Failed to restore application state');
		}
	});
</script>

{#if devDesignLab}
	<DesignLab />
{:else}
<ErrorHandler error={runtimeError}>
	{#if showWelcome}
		<div class="app">
			<header class="stripe" aria-label="VisionMachine">
				<div class="stripe-clip">
					<div class="stripe-scroll" aria-hidden="true">
						{#each Array(24) as _, i}
							<span class="stripe-letter">VM</span>
						{/each}
					</div>
				</div>

				<!-- The stripe is the welcome screen's own window chrome
				     (decorations are off globally): the logo medallion + controls
				     band are drag targets so the window moves at any width,
				     while the interactive select stays clickable. -->
				<div class="stripe-logo" data-tauri-drag-region>
					<div class="film-frame film-frame-logo" role="img" aria-label="VisionMachine">
						<img src="/icons/vm-mark-128.png" alt="VisionMachine" class="film-mark" />
					</div>
				</div>

				<div class="stripe-controls" data-tauri-drag-region>
					<span class="stripe-version">v{APP_CONSTANTS.strings.version}</span>
					<select class="theme-select" value={selectedTheme} onchange={(e) => applyTheme(e.currentTarget.value)}>
						{#each APP_CONSTANTS.themes as theme}
							<option value={theme.id}>{theme.name}</option>
						{/each}
					</select>
					<WindowControls />
				</div>
			</header>

			{#if error}
				<div class="error-banner">
					<span>{error}</span>
				</div>
			{/if}

			<main class="main">
				{#if accounts.length > 0}
					<WelcomeAccounts
						{accounts}
						onAccountClick={handleAccountClick}
						onDeleteClick={handleDeleteAccountClick}
					/>
				{/if}
				<div class="welcome-card">
					<h1 class="welcome-title">{APP_CONSTANTS.strings.welcomeTitle}</h1>
					<p class="hint">{APP_CONSTANTS.strings.enterName}</p>
					
					<input 
						value={userName}
						oninput={(e) => userName = e.currentTarget.value}
						placeholder={APP_CONSTANTS.strings.namePlaceholder} 
						class="input"
						type="text"
						onkeydown={handleKeyDown}
					/>
					
					<button 
						class="btn btn-primary" 
						disabled={isNameEmpty}
						onclick={handleLogin}
					>
						{APP_CONSTANTS.strings.getStarted}
					</button>
				</div>
			</main>

			{#if notice}
				<div class="notice-banner" role="status">
					<span>{notice}</span>
					<button class="notice-dismiss" title="Dismiss" onclick={() => (notice = '')}>×</button>
				</div>
			{/if}

			<WelcomeDeleteModal
				account={deleteTarget}
				busy={deleting}
				onConfirm={(deleteAll: boolean) => deleteTarget && performAccountDelete(deleteAll, deleteTarget)}
				onCancel={() => {
					if (!deleting) deleteTarget = null;
				}}
			/>

			<Footer />
		</div>
		{:else}
			<div id="workspace-container">
				<Workspace
					{userName}
					{selectedTheme}
					{layoutMode}
					showWelcome={showWelcome}
					onlogout={handleLogout}
					onthemeChange={handleThemeChange}
					onlayoutChange={handleLayoutChange}
				/>
			</div>
			<!-- The in-app RAM/leak/stall chip — DEV ONLY. Mounted in the
				 live-app branch so its 8 s tick runs: it drives
				 reportToDashboard() (feeds the live dashboard's renderer
				 card) and flushPipelineDiag() (the backend log ring). It was
				 previously never rendered, so neither ran — the dashboard's
				 "renderer not reporting" + near-empty pipeline log were both
				 caused by this missing mount. Release builds ship without
				 the chip AND without its polling/reporting side effects. -->
			{#if import.meta.env.DEV}
				<div class="ram-chip-host">
					<RamMonitor />
				</div>
			{/if}
		{/if}
</ErrorHandler>
{/if}

<style>
	* { margin: 0; padding: 0; box-sizing: border-box; }

	/* The RAM/leak/stall chip lives just below the top-right corner of the
	   workspace (the 44px frame-top strip stays clear of it — the host
	   previously sat on top of the kb-hint/help/window-control cluster):
	   diagnostic, never in the layout flow (position:fixed so it can't
	   reflow the composer or steal a click). */
	.ram-chip-host {
		position: fixed;
		top: 50px;
		right: 10px;
		z-index: 50;
		opacity: 0.92;
	}

	.app {
		display: flex;
		flex-direction: column;
		min-height: 100vh;
		height: 100vh;
		width: 100%;
		background: var(--bg-primary);
	}

	/* Full-width horizontal film-stripe band. A solid top margin sets the
	   strip off the window edge; the film edge text ("VM" repeated, letters
	   interlocking) scrolls slowly along the band, and the logo medallion
	   sits on top of it in the left zone — a film frame on the icon's own
	   black/gray surface. */
	.stripe {
		position: relative;
		width: 100%;
		margin-top: 28px;
		height: 92px;
		flex-shrink: 0;
		overflow: hidden;
		background: #101014;
		border-top: 1px solid var(--border);
		border-bottom: 1px solid var(--border);
		/* Single-row chrome: the logo medallion (left) and the controls
		   cluster (right, margin-left:auto) share ONE 92px line. The band
		   used to be block-level, so the two stacked vertically and
		   overflow:hidden clipped the controls row entirely off-screen
		   (the welcome page looked like it had no window buttons). */
		display: flex;
	}

	.stripe-clip {
		position: absolute;
		inset: 0;
		mask-image: linear-gradient(
			to right,
			black 0%,
			black 30%,
			transparent 72%,
			transparent 100%
		);
		-webkit-mask-image: linear-gradient(
			to right,
			black 0%,
			black 30%,
			transparent 72%,
			transparent 100%
		);
	}

	.stripe-scroll {
		position: absolute;
		top: 0;
		left: 0;
		height: 100%;
		display: flex;
		align-items: center;
		white-space: nowrap;
		animation: stripe-move 80s linear infinite;
	}

	@keyframes stripe-move {
		from { transform: translateX(0); }
		to   { transform: translateX(-50%); }
	}

	.stripe-letter {
		font-size: 54px;
		font-weight: 800;
		line-height: 1;
		/* interlock the two glyphs of each pair so the film-edge read as
		   one continuous ribbon, like "W W W" on a movie reel */
		letter-spacing: -0.18em;
		color: rgba(255, 255, 255, 0.12);
		padding-right: 1.18em;
		user-select: none;
	}

	/* The logo zone: a single film frame containing the mark, hovering
	   over the scrolling lettering, with a fixed 56px start margin. */
	.stripe-logo {
		position: relative;
		z-index: 1;
		display: flex;
		align-items: center;
		width: 320px;
		padding-left: 56px;
		box-sizing: border-box;
		height: 100%;
	}

	.film-frame-logo {
		position: relative;
		width: 72px;
		height: 72px;
		background: #0f0f13;
		border-radius: 8px;
		overflow: hidden;
		box-shadow:
			inset 0 0 0 1px rgba(255, 255, 255, 0.10),
			0 6px 24px rgba(0, 0, 0, 0.55);
	}

	.film-mark {
		position: absolute;
		inset: 0;
		width: 100%;
		height: 100%;
		object-fit: cover;
		/* the mark art sits in the middle band of the square, so a slight
		   upward shift centers the "VM" glyph inside the frame */
		object-position: 50% 44%;
		scale: 1.15;
	}

	.stripe-controls {
		position: relative;
		z-index: 1;
		display: flex;
		align-items: center;
		gap: 14px;
		margin-left: auto;
		height: 100%;
		padding-right: 24px;
		box-sizing: border-box;
	}

	.stripe-version {
		font-size: 0.7rem;
		letter-spacing: 0.04em;
		color: var(--text-muted);
		font-weight: 600;
	}

	.theme-select {
		padding: 6px 12px;
		background: var(--bg-tertiary);
		color: var(--text-primary);
		border: 1px solid var(--border);
		border-radius: 6px;
		cursor: pointer;
		font-size: 0.85rem;
		font-family: inherit;
		transition: all var(--transition-fast);
	}

	.theme-select:focus {
		outline: none;
		border-color: var(--border-light);
		box-shadow: 0 0 0 1px var(--border-light);
	}

	.main {
		flex: 1;
		display: flex;
		align-items: center;
		justify-content: center;
		gap: 32px;
		padding: 32px;
		overflow: auto;
		background: var(--bg-primary);
	}

	.welcome-card {
		text-align: center;
		max-width: 400px;
		width: 100%;
		padding: 40px;
		background: var(--bg-secondary);
		/* Logo stipple motif (ui-fundamentals §10): quiet dither field. */
		background-image: radial-gradient(rgba(255, 255, 255, 0.045) 1px, transparent 1.4px);
		background-size: 5px 5px;
		border-radius: 8px;
		border: 1px solid var(--border);
		box-shadow: var(--shadow-md);
	}

	.welcome-title {
		font-size: 1.8rem;
		margin-bottom: 16px;
		color: var(--text-primary);
		font-weight: 700;
		letter-spacing: -0.02em;
	}

	.hint {
		font-size: 0.9rem;
		color: var(--text-muted);
		margin-bottom: 24px;
	}

	.input {
		width: 100%;
		padding: 12px 16px;
		margin-bottom: 16px;
		background: var(--bg-primary);
		border: 1px solid var(--border);
		border-radius: 8px;
		color: var(--text-primary);
		font-size: 1rem;
		font-family: inherit;
		transition: all var(--transition-fast);
	}

	.input:focus {
		outline: none;
		border-color: var(--border-light);
		box-shadow: 0 0 0 1px var(--border-light);
	}

	.btn {
		padding: 12px 32px;
		font-size: 1rem;
		font-weight: 600;
		border-radius: 8px;
		cursor: pointer;
		transition: all var(--transition-fast);
		border: none;
		font-family: inherit;
	}

	.btn-primary {
		background: var(--accent);
		color: #fff;
		box-shadow: inset 1px 1px 0 rgba(255, 255, 255, 0.22), inset -1px -1px 0 rgba(0, 0, 0, 0.35);
	}

	.btn-primary:hover:not(:disabled) {
		box-shadow: inset 1px 1px 0 rgba(255, 255, 255, 0.3), inset -1px -1px 0 rgba(0, 0, 0, 0.35);
	}

	.btn-primary:active:not(:disabled) {
		transform: translateY(0);
	}

	.btn-primary:disabled {
		opacity: 0.5;
		cursor: not-allowed;
		transform: none;
		box-shadow: none;
	}

	.error-banner {
		padding: 12px;
		background: rgba(220, 38, 38, 0.1);
		color: #ff6b6b;
		text-align: center;
		border-bottom: 1px solid rgba(220, 38, 38, 0.3);
		font-size: 13px;
	}

	.notice-banner {
		display: flex;
		align-items: center;
		gap: 10px;
		padding: 12px 16px;
		background: rgba(34, 197, 94, 0.1);
		color: #4ade80;
		border-top: 1px solid rgba(34, 197, 94, 0.3);
		font-size: 13px;
		flex-shrink: 0;
	}

	.notice-banner span {
		flex: 1;
		word-break: break-word;
		text-align: center;
	}

	.notice-dismiss {
		border: none;
		background: transparent;
		color: #4ade80;
		font-size: 1rem;
		line-height: 1;
		cursor: pointer;
	}

	.notice-dismiss:hover {
		color: #22c55e;
	}
</style>