import { MemoryBoard } from "../features/memory/MemoryBoard";
import { LargeTitle } from "../ui";
import { Page } from "./Page";

/** Hafıza ekranı: notlar, onay bekleyen öneriler ve hızlı yakalama. */
export function Memory() {
  return (
    <Page title="Hafıza">
      {(progress) => (
        <>
          <LargeTitle title="Hafıza" summary="Notların, önerilen anılar ve kaynak makbuzları" progress={progress} />
          <MemoryBoard />
        </>
      )}
    </Page>
  );
}
