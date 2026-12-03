import { useState } from "react";
import type { Translate } from "./Header";

export type FormRequest = {id:string;message:string;schema:unknown};
type Draft={action:""|"accept"|"decline"|"cancel";content:string};
const empty:Draft={action:"",content:"{}"};

export function McpFormPanel({forms,t,disabled,onSubmit}:{forms:FormRequest[];t:Translate;disabled:boolean;onSubmit:(responses:Record<string,unknown>)=>void}){
  const [drafts,setDrafts]=useState<Record<string,Draft>>({});
  const [error,setError]=useState(false);
  const get=(id:string):Draft=>Object.hasOwn(drafts,id)?drafts[id]:empty;
  const patch=(id:string,delta:Partial<Draft>)=>{
    setError(false);
    setDrafts(prev=>({...prev,[id]:{...get(id),...delta}}));
  };
  const submit=()=>{
    const output:Record<string,unknown>=Object.create(null) as Record<string,unknown>;
    try{
      for(const form of forms){
        const draft=get(form.id);
        if(!draft.action)throw Error("missing action");
        if(draft.action==="accept"){
          const content:unknown=JSON.parse(draft.content);
          if(!content||typeof content!=="object"||Array.isArray(content))throw Error("invalid response");
          output[form.id]={action:"accept",content};
        }else output[form.id]={action:draft.action};
      }
      setError(false);
      onSubmit(output);
    }catch{setError(true);}
  };
  return <section className="mcp-call">
    <h3>{t("mcp.formTitle")}</h3>
    <p className="mcp-warning">{t("mcp.formWarning")}</p>
    {forms.map((form,index)=><fieldset key={form.id} disabled={disabled}>
      <legend>{t("mcp.formRequest",{number:index+1})}</legend>
      <p>{form.message}</p>
      <details><summary>{t("mcp.schema")}</summary><pre className="mcp-result">{JSON.stringify(form.schema,null,2)}</pre></details>
      <label>{t("mcp.formAction")}<select value={get(form.id).action} onChange={e=>patch(form.id,{action:e.target.value as Draft["action"]})}>
        <option value="">{t("mcp.formChoose")}</option>
        <option value="accept">{t("mcp.formAccept")}</option>
        <option value="decline">{t("mcp.formDecline")}</option>
        <option value="cancel">{t("mcp.formCancel")}</option>
      </select></label>
      {get(form.id).action==="accept"&&<label>{t("mcp.formContent")}<textarea className="mcp-json" rows={4} value={get(form.id).content} spellCheck={false}
        onChange={e=>patch(form.id,{content:e.target.value})}/></label>}
    </fieldset>)}
    {error&&<p role="alert">{t("mcp.formInvalid")}</p>}
    <button type="button" disabled={disabled||forms.some(f=>!get(f.id).action)} onClick={submit}>{t("mcp.formSubmit")}</button>
  </section>;
}
