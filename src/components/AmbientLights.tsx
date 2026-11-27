/** Quattro luci soffuse, una per angolo. Ognuna arriva fin quasi a metà dei due lati che tocca. */
export default function AmbientLights() {
  return (
    <div className="lights" aria-hidden="true">
      <i className="light tl" />
      <i className="light tr" />
      <i className="light bl" />
      <i className="light br" />
    </div>
  );
}
