<script lang="ts">
  import type { Space } from '../lib/api';
  import MemorySearch from './MemorySearch.svelte';
  import WorkJournal from './WorkJournal.svelte';

  let { user, project, journal, initial, cache, onexpired, onclose }: {
    user: string; project?: Space; journal?: boolean; initial?:string; cache:{history:Map<string,unknown>;withoutHuman:Set<string>}; onexpired: () => void; onclose: () => void;
  } = $props();
</script>

{#if journal && project}
  <WorkJournal {user} {project} {onexpired} {onclose} />
{:else}
  <MemorySearch {initial} {cache} {user} {project} {onexpired} {onclose} />
{/if}
