import { Activations } from "./Activations";
import { useAmounts } from "./Amounts";
import { Timeline } from "./Timeline";
import { t } from "./i18n";

export function Appliances() {
  const { taxes, select } = useAmounts();
  return (
    <>
      <div className="head">
        <h2>{t("Aparatos")}</h2>
        {select}
      </div>
      <Timeline taxes={taxes} />
      <Activations />
    </>
  );
}
