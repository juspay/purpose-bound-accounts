Feature: Transfers to a normal account in the admin UI
  A PB account's page sends money from either pool to a normal account. The
  transfer's page shows which way the money went, posts or voids a pending
  one, and never offers Reverse.

  Scenario: A pending transfer from the others pool to a normal account is posted from its page
    Given a normal account exists for holder "pbt-ui-ann-01"
    And a "health" account exists for holder "pbt-ui-ann-01" with origin IFSC "HDFC0082001" and account number "9082001001"
    And the account has 1000 in self-pool and 5000 in others-pool
    When I open the transfer to a normal account form for the PB account
    And I fill the transfer to a normal account form with 2000 paisa from the others pool
    And I fill the transfer category with "reimbursement"
    And I select "Hold as pending" mode
    And I submit the transfer to a normal account form
    Then I land on the transfer detail page
    And the transfer detail page shows status "pending"
    And I should see "PB → normal transfer" on the page
    And the transfer detail page shows category "reimbursement"
    And the transfer detail page leads back to the PB account
    And the Reverse button is not visible on the transfer detail page
    When I click the post button on the transfer detail page
    Then the transfer detail page shows status "posted"
    And the PB account page shows available others as "30.00"
    And the normal account page shows available balance as "20.00"

  # A hold made through the API has no admin form to come back to. Its
  # PB-side row's transaction page links to the transfer page, where it is
  # posted.
  Scenario: A pending transfer to a normal account made through the API is posted from its transaction page
    Given a normal account exists for holder "pbt-ui-dee-01"
    And a "health" account exists for holder "pbt-ui-dee-01" with origin IFSC "HDFC0082004" and account number "9082004001"
    And the account has 0 in self-pool and 5000 in others-pool
    And a pending transfer of 2000 paisa from the PB account's others pool to the normal account was made through the API
    When I open the transaction page of that transfer's PB-side row
    And I follow the Open transfer link
    Then I land on the transfer detail page
    And the transfer detail page shows status "pending"
    And I should see "PB → normal transfer" on the page
    When I click the post button on the transfer detail page
    Then the transfer detail page shows status "posted"
    And the PB account page shows available others as "30.00"
    And the normal account page shows available balance as "20.00"

  Scenario: A transfer to a normal account larger than the pool shows the error on the form and keeps what was entered
    Given a normal account exists for holder "pbt-ui-ben-01"
    And a "health" account exists for holder "pbt-ui-ben-01" with origin IFSC "HDFC0082002" and account number "9082002001"
    And the account has 1000 in self-pool and 0 in others-pool
    When I open the transfer to a normal account form for the PB account
    And I fill the transfer to a normal account form with 2000 paisa from the self pool
    And I fill the transfer category with "household"
    And I submit the transfer to a normal account form
    Then the transfer to a normal account form shows an error containing "Insufficient funds"
    And the transfer to a normal account form still shows 2000 paisa and category "household"
    And the PB account page shows available self as "10.00"

  Scenario: A normal account created with a label shows it on its page and in the list
    When I navigate to the new normal account form
    And I submit the normal account form with holder "pbt-ui-cal-01" and label "household"
    Then the normal account page shows label "household"
    When I navigate to the new normal account form
    Then I should see "household" on the page
