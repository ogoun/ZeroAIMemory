<script lang="ts">
  let { name, id }: { name: string; id: string } = $props();
</script>

<p class="small owner">
  Владелец токена <strong>{name}</strong>
  {#if name !== id}<code>{id}</code>{/if}
</p>

<style>
  .owner {
    overflow-wrap: anywhere;
    margin: 0.4rem 0;
  }
  code {
    white-space: normal;
    font-size: 0.9em;
  }
</style>
