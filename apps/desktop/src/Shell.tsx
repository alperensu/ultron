import { useEffect } from "react";
import { AppSidebar } from "./features/sidebar/AppSidebar";
import { Chat } from "./screens/Chat";
import { Memory } from "./screens/Memory";
import { QuickCaptureProvider } from "./features/memory/QuickCapture";
import { Settings } from "./screens/Settings";
import { QuotaProvider } from "./features/quota/QuotaProvider";
import { Today } from "./screens/Today";
import { useRoute } from "./state/router";
import { useStore } from "./state/store";
import { ApprovalProvider } from "./features/approvals/ApprovalProvider";

/** Uygulama kabuğu: kenar çubuğu + rotaya göre ekran. Üstte sekme çubuğu yoktur. */
export function Shell() {
  const store = useStore();
  const route = useRoute();

  useEffect(() => store.start(), [store]);

  return (
    <QuotaProvider><ApprovalProvider><QuickCaptureProvider>
      <div className="ui-shell">
        <AppSidebar />
        {route.name === "chat" ? (
          <Chat key={route.chatId} chatId={route.chatId} />
        ) : route.name === "memory" ? (
          <Memory />
        ) : route.name === "settings" ? (
          <Settings />
        ) : (
          <Today />
        )}
      </div>
    </QuickCaptureProvider></ApprovalProvider></QuotaProvider>
  );
}
