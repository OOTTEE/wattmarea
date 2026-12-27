import { Activations } from "./Activations";
import { useAmounts } from "./Amounts";
import { Timeline } from "./Timeline";

export function Appliances() {
  const { taxes, select } = useAmounts();
  return (
    <>
      <div className="head">
        <h2>Aparatos</h2>
        {select}
      </div>
      <Timeline taxes={taxes} />
      <Activations />
    </>
  );
}
