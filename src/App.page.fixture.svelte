<script lang="ts">
  // A page that renders, then throws in its effect: App.page.test.ts checks the boundary takes that too.
  $effect(() => {
    throw new Error("boom in effect");
  });
</script>

<p class="drawn">drawn</p>
