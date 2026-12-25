<script lang="ts">
  import type { Space } from '../lib/api';
  import MemorySearch from './MemorySearch.svelte';
  import WorkJournal from './WorkJournal.svelte';

  let { user, project, journal, onexpired, onclose }: {
    user: string; project?: Space; journal?: boolean; onexpired: () => void; onclose: () => void;
  } = $props();
</script>

{#if journal && project}
  <WorkJournal {project} {onexpired} {onclose} />
{:else}
  <MemorySearch {user} {project} {onexpired} {onclose} />
{/if}
