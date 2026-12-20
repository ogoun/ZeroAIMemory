<script lang="ts">
  import type { NodeInfo } from '../lib/api';
  import HumanDialog from './HumanDialog.svelte';
  import ReflectionDialog from './ReflectionDialog.svelte';
  import ShareTeamDialog from './ShareTeamDialog.svelte';
  import NoteExportDialog from './NoteExportDialog.svelte';

  let { user, node, action, onclose, onexpired }: {
    user: string;
    node: NodeInfo;
    action: 'human' | 'team' | 'export' | 'reflect';
    onclose: () => void;
    onexpired: () => void;
  } = $props();
</script>

{#if action === 'reflect'}
  <ReflectionDialog {user} {node} {onclose} {onexpired} />
{:else if action === 'human'}
  <HumanDialog {user} {node} {onclose} {onexpired} />
{:else if action === 'team'}
  <ShareTeamDialog source={`n:${node.id}`} title={node.path} {onclose} {onexpired} />
{:else}
  <NoteExportDialog {user} node={node.id} path={node.path} {onclose} {onexpired} />
{/if}
