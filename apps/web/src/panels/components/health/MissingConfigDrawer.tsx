import { FontAwesomeIcon } from "@fortawesome/react-fontawesome";
import { faPlus } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { Button } from "@/components/ui/button";
import type { ConfigItem } from "./configUsage";
import { ConsumersSection } from "./ConsumersSection";
import { DetailDrawer } from "./DetailDrawer";
import type { HealthSummary } from "./tones";

/** Drawer for a ConfigMap or Secret that pods ask for but that doesn't exist. */
export function MissingConfigDrawer({
  item,
  summary,
  onAsk,
  onCreate,
  onClose,
}: {
  item: ConfigItem<unknown>;
  summary: HealthSummary;
  onAsk: () => void;
  onCreate: () => void;
  onClose: () => void;
}) {
  const n = item.consumers.length;
  return (
    <DetailDrawer
      name={item.name}
      namespace={item.namespace}
      summary={summary}
      subtitle={`Needed by ${n} ${n === 1 ? "app" : "apps"}`}
      menu={[[{ icon: faPlus, label: "Create it…", onClick: onCreate }]]}
      onAsk={onAsk}
      onClose={onClose}
      problemAction={
        <Button variant="muted" size="sm" onClick={onCreate}>
          <FontAwesomeIcon icon={faPlus} /> Create it
        </Button>
      }
      toolbar={null}
    >
      <ConsumersSection title="Needed by" namespace={item.namespace} consumers={item.consumers} tone="failing" />
    </DetailDrawer>
  );
}
