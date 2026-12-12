import { useState } from "react";
import { faRectangleList, faBoxOpen, faStore } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { TabBar, Tab } from "@/components/ui/Tabs";
import { PanelHeader } from "@/panels/components/PanelHeader";
import { PanelSearch } from "@/panels/components/PanelSearch";
import { PanelSort } from "@/panels/components/PanelSort";
import type { HelmRelease } from "@rigel/k8s/src/helm";
import { ReleasesView } from "./ReleasesView";
import { RELEASE_SORTS } from "./releases";
import { InstallChartView } from "./InstallChartView";
import { BrowseChartsView } from "./BrowseChartsView";
import type { ChartPrefill } from "./installPrefill";

export default function HelmPanel() {
  const [tab, setTab] = useState("releases");
  const [prefill, setPrefill] = useState<HelmRelease | null>(null);
  const [chartPrefill, setChartPrefill] = useState<ChartPrefill | null>(null);
  const [search, setSearch] = useState("");
  const [sortValue, setSortValue] = useState("name");
  const [sortDir, setSortDir] = useState<"asc" | "desc">("asc");

  return (
    <div className="flex h-full flex-col">
      <PanelHeader title="Helm" subtitle="Installed releases and chart repositories">
        {tab === "releases" && (
          <>
            <PanelSearch value={search} onValueChange={setSearch} placeholder="Search release or chart" className="w-52" />
            <PanelSort options={RELEASE_SORTS} value={sortValue} onValueChange={setSortValue} direction={sortDir} onDirectionChange={setSortDir} />
          </>
        )}
        <TabBar value={tab} onValueChange={setTab}>
          <Tab value="releases" icon={faRectangleList}>Releases</Tab>
          <Tab value="browse" icon={faStore}>Browse charts</Tab>
          <Tab value="install" icon={faBoxOpen}>Install chart</Tab>
        </TabBar>
      </PanelHeader>
      {tab === "releases" ? (
        <ReleasesView
          search={search}
          sortValue={sortValue}
          sortDir={sortDir}
          onUpgrade={(r) => {
            setPrefill(r);
            setChartPrefill(null);
            setTab("install");
          }}
        />
      ) : (
        <div className="flex min-h-0 flex-1 flex-col gap-4 p-4">
          {tab === "browse" ? (
            <BrowseChartsView
              onPickChart={(c) => {
                setChartPrefill({ source: c.source, version: c.version || null, suggestedName: c.name });
                setTab("install");
              }}
            />
          ) : (
            <InstallChartView prefill={prefill} chartPrefill={chartPrefill} />
          )}
        </div>
      )}
    </div>
  );
}
